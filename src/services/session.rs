//! Long-lived Hyprland session runtime.
//!
//! Three worker threads keep all socket work off the GPUI thread:
//!
//! - the event worker subscribes to `.socket2.sock`, then takes a request-socket
//!   snapshot, then forwards parsed events in order;
//! - the command worker turns typed workspace intent into compositor commands;
//! - the surface worker reads where the windows and layer surfaces are: on
//!   each compositor event, when the view asks, and on a timer only while the
//!   view asked for one.
//!
//! The event worker reconnects with bounded backoff and always takes a fresh
//! snapshot. Every connection attempt gets a new session number so the view can
//! reject updates and command results from an obsolete connection.

use std::{
    io::{self, Read},
    os::unix::net::UnixStream,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use derive_more::Display;
use log::warn;
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::domain::{ActionId, WorkspaceId};
use crate::services::hyprland::{self, DispatchSyntax, Event, Monitor, Snapshot, SocketPaths};
use crate::{Error, Failure};

/// Connection attempts after a loss before the bar reports `offline` instead
/// of `reconnecting`. The runtime keeps trying after that.
pub const MAX_RETRIES: u32 = 8;

/// Maximum number of queued compositor commands. A full queue fails fast and
/// never blocks the GPUI thread.
pub const COMMAND_QUEUE_CAPACITY: usize = 16;

/// How long one poll waits before the worker checks its stop flag.
const POLL_TIMEOUT: Duration = Duration::from_millis(500);

/// How often the surface worker asks the compositor where its windows are,
/// while the view asked it to poll.
const SURFACE_POLL: Duration = Duration::from_millis(250);

/// Upper bound for one unparsed event line, to keep a malformed stream bounded.
const MAX_EVENT_LINE: usize = 64 * 1024;

/// The dispatch syntax is not known yet.
const SYNTAX_UNKNOWN: u8 = 0;

/// The compositor uses the keyword dispatcher.
const SYNTAX_LEGACY: u8 = 1;

/// The compositor uses the Lua dispatcher.
const SYNTAX_LUA: u8 = 2;

fn syntax_code(syntax: DispatchSyntax) -> u8 {
    match syntax {
        DispatchSyntax::Legacy => SYNTAX_LEGACY,
        DispatchSyntax::Lua => SYNTAX_LUA,
    }
}

fn syntax_from_code(code: u8) -> DispatchSyntax {
    match code {
        SYNTAX_LUA => DispatchSyntax::Lua,
        _ => DispatchSyntax::Legacy,
    }
}

/// The dispatch syntax of the connected compositor.
///
/// The version is read once and then remembered. A compositor that does not
/// answer keeps the keyword syntax, and the dispatcher tries both forms.
fn resolve_dispatch_syntax(paths: &SocketPaths, known: &AtomicU8) -> DispatchSyntax {
    let code = known.load(Ordering::Acquire);
    if code != SYNTAX_UNKNOWN {
        return syntax_from_code(code);
    }

    let syntax = match hyprland::compositor_version(paths) {
        Ok(version) => DispatchSyntax::from_version(&version),
        Err(_) => DispatchSyntax::Legacy,
    };
    let _ = known.compare_exchange(
        SYNTAX_UNKNOWN,
        syntax_code(syntax),
        Ordering::AcqRel,
        Ordering::Acquire,
    );
    syntax
}

/// One message from the runtime to the view.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionUpdate {
    /// A new connection exists. The view resets compositor state on a new id.
    Connected {
        session: u64,
    },

    /// The first confirmed picture of the new connection.
    Snapshot {
        session: u64,
        snapshot: Snapshot,
    },

    /// One compositor event that followed the snapshot.
    Event {
        session: u64,
        event: Event,
    },

    /// The connection ended. `retrying` says whether another attempt follows.
    Disconnected {
        session: u64,
        reason: Failure,
        retrying: bool,
    },

    /// A typed command finished, successfully or not.
    CommandFinished {
        session: u64,
        action: ActionId,
        result: Result<(), Failure>,
    },

    /// The confirmed main keyboard layout after a switch attempt.
    KeyboardLayoutChanged {
        session: u64,
        result: Result<hyprland::KeyboardLayout, Failure>,
    },
    WallpaperBorderFailed {
        session: u64,
        reason: Failure,
    },
    WorkspaceFocus {
        session: u64,
        workspace: WorkspaceId,
        address: Option<String>,
    },
    WorkspaceDragLayout {
        session: u64,
        drag: u64,
        rectangles: Vec<hyprland::WorkspaceRectangle>,
    },
    WorkspaceDropFailed {
        session: u64,
        reason: Failure,
    },

    /// A refreshed monitor snapshot, or the reason the refresh failed.
    MonitorSnapshot {
        session: u64,
        monitors: Result<Vec<Monitor>, Failure>,
    },

    /// The windows and layer surfaces on every output changed. `None` when
    /// the compositor did not say where they are. The layout is the whole
    /// truth at the time it was read, so it carries no session.
    SurfaceLayout {
        layout: Option<hyprland::SurfaceLayout>,
    },
}

/// How the runtime finds the compositor.
#[derive(Clone, Debug, Default)]
pub struct SessionConfig {
    pub paths: Option<SocketPaths>,
}

impl SessionConfig {
    pub fn from_env() -> Self {
        Self {
            paths: SocketPaths::from_env(),
        }
    }
}

/// A typed request from the view to the command worker.
#[derive(Clone, Debug)]
enum Command {
    FocusWorkspace {
        session: u64,
        action: ActionId,
        workspace: WorkspaceId,
    },
    ActivateWindow {
        session: u64,
        action: ActionId,
        address: String,
        toggle_dock: bool,
    },
    RefreshMonitors {
        session: u64,
    },
    PreviewDragWindow {
        session: u64,
        drag: u64,
        address: String,
        elasticity: u8,
        immediate: bool,
    },
    ShrinkDragWindow {
        session: u64,
        drag: u64,
        address: String,
        pointer: [f32; 2],
        progress: f32,
    },
    RestoreDragWindow {
        drag: u64,
        pointer: Option<[f32; 2]>,
    },
    DropWindow {
        session: u64,
        address: String,
        workspace: WorkspaceId,
    },
    RefreshDragLayout {
        session: u64,
        drag: u64,
    },
    RefreshWorkspaceFocus {
        session: u64,
        workspace: WorkspaceId,
    },
    SwitchKeyboardLayout {
        session: u64,
    },
    WallpaperBorder {
        session: u64,
        accent: Option<crate::theme::Color>,
        done: Option<Sender<()>>,
    },
}

/// Why a command could not enter the runtime queue.
#[derive(Clone, Copy, Debug, Display, Eq, PartialEq)]
pub enum CommandQueueError {
    #[display("the compositor command queue is full")]
    Full,
    #[display("the compositor command worker is closed")]
    Closed,
}

impl std::error::Error for CommandQueueError {}

/// Owns the worker threads and the channels that connect them to the view.
pub struct Session {
    updates: Receiver<SessionUpdate>,
    commands: Sender<Command>,

    /// Wakes the surface worker to read the layout now.
    surfaces: mpsc::SyncSender<()>,

    /// Whether the surface worker also reads the layout on a timer.
    surface_poll: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    inert: bool,
}

impl Session {
    /// Start the event and command workers.
    ///
    /// If a worker thread cannot be spawned, `start` returns the error and
    /// drops the session, whose stop flag ends any worker that already started.
    pub fn start(config: SessionConfig) -> crate::Result<Self> {
        let (update_tx, update_rx) = unbounded();
        let (command_tx, command_rx) = bounded(COMMAND_QUEUE_CAPACITY);
        let (surfaces, surface_wake) = mpsc::sync_channel(1);
        let session = Self {
            updates: update_rx,
            commands: command_tx,
            surfaces,
            surface_poll: Arc::default(),
            stop: Arc::new(AtomicBool::new(false)),
            inert: false,
        };
        let current_session = Arc::new(AtomicU64::new(0));
        let dispatch_syntax = Arc::new(AtomicU8::new(SYNTAX_UNKNOWN));

        {
            let config = config.clone();
            let update_tx = update_tx.clone();
            let stop = Arc::clone(&session.stop);
            let current_session = Arc::clone(&current_session);
            let surfaces = session.surfaces.clone();
            thread::Builder::new()
                .name(crate::services::thread_name::HYPRLAND_EVENTS.to_owned())
                .spawn(move || event_worker(config, update_tx, surfaces, stop, current_session))?;
        }

        {
            let config = config.clone();
            let update_tx = update_tx.clone();
            let stop = Arc::clone(&session.stop);
            let current_session = Arc::clone(&current_session);
            let dispatch_syntax = Arc::clone(&dispatch_syntax);
            thread::Builder::new()
                .name(crate::services::thread_name::HYPRLAND_COMMANDS.to_owned())
                .spawn(move || {
                    command_worker(
                        config,
                        command_rx,
                        update_tx,
                        stop,
                        current_session,
                        dispatch_syntax,
                    )
                })?;
        }

        {
            let stop = Arc::clone(&session.stop);
            let poll = Arc::clone(&session.surface_poll);
            thread::Builder::new()
                .name(crate::services::thread_name::HYPRLAND_SURFACES.to_owned())
                .spawn(move || surface_worker(config, surface_wake, poll, update_tx, stop))?;
        }

        Ok(session)
    }

    pub fn receiver(&self) -> Receiver<SessionUpdate> {
        self.updates.clone()
    }

    /// Build an inert session for offline view and command tests.
    #[cfg(test)]
    pub fn disabled() -> Self {
        let (_update_tx, updates) = unbounded();
        let (commands, _command_rx) = bounded(COMMAND_QUEUE_CAPACITY);
        Self {
            updates,
            commands,
            surfaces: mpsc::sync_channel(1).0,
            surface_poll: Arc::default(),
            stop: Arc::new(AtomicBool::new(false)),
            inert: true,
        }
    }

    /// Build an inert session whose commands go to `queue`.
    #[cfg(test)]
    pub fn from_queue(queue: &CommandQueue) -> Self {
        let (_update_tx, updates) = unbounded();
        Self {
            updates,
            commands: queue.commands.clone(),
            surfaces: mpsc::sync_channel(1).0,
            surface_poll: Arc::default(),
            stop: Arc::new(AtomicBool::new(false)),
            inert: true,
        }
    }

    /// Whether this session has no live compositor worker.
    pub(crate) fn is_inert(&self) -> bool {
        self.inert
    }

    /// Queue a workspace focus request without blocking the GPUI thread.
    pub fn focus_workspace(
        &self,
        session: u64,
        action: ActionId,
        workspace: WorkspaceId,
    ) -> Result<(), CommandQueueError> {
        self.try_send(Command::FocusWorkspace {
            session,
            action,
            workspace,
        })
    }

    /// Queue a native drag preview of `address` without blocking the GPUI
    /// thread. The worker ignores a repeat for a drag that already has one.
    pub fn preview_drag_window(
        &self,
        session: u64,
        drag: u64,
        address: &str,
        elasticity: u8,
        immediate: bool,
    ) -> Result<(), CommandQueueError> {
        self.try_send(Command::PreviewDragWindow {
            session,
            drag,
            address: address.to_owned(),
            elasticity,
            immediate,
        })
    }

    pub fn set_drag_shrunk(
        &self,
        session: u64,
        drag: u64,
        address: &str,
        pointer: [f32; 2],
        progress: f32,
    ) -> Result<(), CommandQueueError> {
        self.try_send(Command::ShrinkDragWindow {
            session,
            drag,
            address: address.to_owned(),
            pointer,
            progress,
        })
    }

    pub fn try_restore_drag_window(
        &self,
        drag: u64,
        pointer: Option<[f32; 2]>,
    ) -> Result<(), CommandQueueError> {
        self.try_send(Command::RestoreDragWindow { drag, pointer })
    }

    pub fn restore_drag_window(&self, drag: u64) -> impl Future<Output = ()> + use<> {
        let commands = self.commands.clone();
        async move {
            let _ = commands
                .send(Command::RestoreDragWindow {
                    drag,
                    pointer: None,
                })
                .await;
        }
    }

    pub fn drop_window(
        &self,
        session: u64,
        address: String,
        workspace: WorkspaceId,
    ) -> Result<(), CommandQueueError> {
        self.try_send(Command::DropWindow {
            session,
            address,
            workspace,
        })
    }

    pub fn refresh_drag_layout(&self, session: u64, drag: u64) -> Result<(), CommandQueueError> {
        self.try_send(Command::RefreshDragLayout { session, drag })
    }

    /// Refresh focus after a workspace switch.
    pub fn refresh_workspace_focus(
        &self,
        session: u64,
        workspace: WorkspaceId,
    ) -> Result<(), CommandQueueError> {
        self.try_send(Command::RefreshWorkspaceFocus { session, workspace })
    }

    /// Ask for the surface layout now. A request made while one is waiting
    /// is the same request.
    pub fn refresh_surfaces(&self) {
        let _ = self.surfaces.try_send(());
    }

    /// Read the surface layout every [`SURFACE_POLL`] while `poll`, and
    /// otherwise only on a compositor event or a request.
    ///
    /// Hyprland sends no event when a window moves or changes size, so the
    /// view asks for the timer while such a move could change what it draws.
    pub fn poll_surfaces(&self, poll: bool) {
        if self.surface_poll.swap(poll, Ordering::AcqRel) != poll {
            // The worker picks its next wait when it wakes.
            let _ = self.surfaces.try_send(());
        }
    }

    /// Whether the view asked the surface worker to poll.
    #[cfg(test)]
    pub fn polls_surfaces(&self) -> bool {
        self.surface_poll.load(Ordering::Acquire)
    }

    /// Queue a monitor geometry refresh.
    pub fn refresh_monitors(&self, session: u64) -> Result<(), CommandQueueError> {
        self.try_send(Command::RefreshMonitors { session })
    }

    /// Queue a window activation request without blocking the GPUI thread.
    pub fn activate_window(
        &self,
        session: u64,
        action: ActionId,
        address: String,
        toggle_dock: bool,
    ) -> Result<(), CommandQueueError> {
        self.try_send(Command::ActivateWindow {
            session,
            action,
            address,
            toggle_dock,
        })
    }

    /// Queue a keyboard layout switch request.
    pub fn switch_keyboard_layout(&self, session: u64) -> Result<(), CommandQueueError> {
        self.try_send(Command::SwitchKeyboardLayout { session })
    }

    pub fn set_wallpaper_border(
        &self,
        session: u64,
        accent: Option<crate::theme::Color>,
    ) -> Result<(), CommandQueueError> {
        self.try_send(Command::WallpaperBorder {
            session,
            accent,
            done: None,
        })
    }

    pub fn clear_wallpaper_border(&self, session: u64) -> impl Future<Output = ()> + use<> {
        let commands = self.commands.clone();
        async move {
            let (done, wait) = async_channel::bounded(1);
            if commands
                .send(Command::WallpaperBorder {
                    session,
                    accent: None,
                    done: Some(done),
                })
                .await
                .is_ok()
            {
                let _ = wait.recv().await;
            }
        }
    }

    fn try_send(&self, command: Command) -> Result<(), CommandQueueError> {
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                TrySendError::Full(_) => CommandQueueError::Full,
                TrySendError::Closed(_) => CommandQueueError::Closed,
            })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // The surface worker may be waiting for a wake with no timeout.
        let _ = self.surfaces.try_send(());
    }
}

/// The command queue of a test session. The test reads it in place of the
/// command worker.
#[cfg(test)]
pub struct CommandQueue {
    commands: Sender<Command>,
    received: Receiver<Command>,
}

#[cfg(test)]
impl Default for CommandQueue {
    fn default() -> Self {
        let (commands, received) = bounded(COMMAND_QUEUE_CAPACITY);
        Self { commands, received }
    }
}

#[cfg(test)]
impl CommandQueue {
    /// Take the queued commands and return the addresses of the windows they
    /// activate, oldest first.
    pub fn take_window_activations(&self) -> Vec<String> {
        std::iter::from_fn(|| self.received.try_recv().ok())
            .filter_map(|command| match command {
                Command::ActivateWindow { address, .. } => Some(address),
                _ => None,
            })
            .collect()
    }
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
fn event_worker(
    config: SessionConfig,
    updates: Sender<SessionUpdate>,
    surfaces: mpsc::SyncSender<()>,
    stop: Arc<AtomicBool>,
    current_session: Arc<AtomicU64>,
) {
    let mut attempt: u32 = 0;
    let mut session: u64 = 0;

    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }

        let Some(paths) = config.paths.clone() else {
            let _ = updates.send_blocking(SessionUpdate::Disconnected {
                session,
                reason: Error::custom("HYPRLAND_INSTANCE_SIGNATURE is not set").into(),
                retrying: false,
            });
            return;
        };

        let stream = match UnixStream::connect(paths.events()) {
            Ok(stream) => stream,
            Err(error) => {
                if !report_and_wait(
                    &updates,
                    &stop,
                    &current_session,
                    session,
                    format!("event socket: {error}").into(),
                    &mut attempt,
                ) {
                    return;
                }
                continue;
            }
        };

        // Subscribe before taking the snapshot. Anything that changes between
        // the two steps arrives on the event stream and is applied afterwards.
        session = session.saturating_add(1);
        attempt = 0;
        current_session.store(session, Ordering::Release);
        if updates
            .send_blocking(SessionUpdate::Connected { session })
            .is_err()
        {
            return;
        }
        // A compositor that was away may have put its surfaces anywhere.
        let _ = surfaces.try_send(());

        match Snapshot::fetch(&paths) {
            Ok(snapshot) => {
                if updates
                    .send_blocking(SessionUpdate::Snapshot { session, snapshot })
                    .is_err()
                {
                    return;
                }
            }
            Err(error) => {
                if !report_and_wait(
                    &updates,
                    &stop,
                    &current_session,
                    session,
                    format!("snapshot: {error}").into(),
                    &mut attempt,
                ) {
                    return;
                }
                continue;
            }
        }

        let reason = match read_events(&stream, &updates, &surfaces, &stop, session) {
            Ok(()) => Error::custom("event stream closed"),
            Err(error) => Error::custom(format!("event stream: {error}")),
        };

        if !report_and_wait(
            &updates,
            &stop,
            &current_session,
            session,
            reason,
            &mut attempt,
        ) {
            return;
        }
    }
}

/// Read event lines until EOF, the stop flag, or an error.
///
/// Every line wakes the surface worker, whether or not the view takes the
/// event: most events move a window or a layer surface, and the layer events
/// are among those the view does not take.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
fn read_events(
    stream: &UnixStream,
    updates: &Sender<SessionUpdate>,
    surfaces: &mpsc::SyncSender<()>,
    stop: &AtomicBool,
    session: u64,
) -> io::Result<()> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];

    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }

        let poll_fd = PollFd::new(stream, PollFlags::IN);
        match poll(
            &mut [poll_fd],
            Some(&Timespec {
                tv_sec: POLL_TIMEOUT.as_secs() as i64,
                tv_nsec: POLL_TIMEOUT.subsec_nanos() as i64,
            }),
        ) {
            Ok(0) => continue,
            Ok(_) => {}
            Err(error) if error == rustix::io::Errno::INTR => continue,
            Err(error) => return Err(io::Error::from(error)),
        }

        let mut read_stream = stream;
        match read_stream.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(count) => {
                buffer.extend_from_slice(&chunk[..count]);
                if buffer.len() > MAX_EVENT_LINE && !buffer.contains(&b'\n') {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "event line exceeds the size limit",
                    ));
                }
                while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=end).collect();
                    let text = String::from_utf8_lossy(&line[..line.len() - 1]);
                    let _ = surfaces.try_send(());
                    if let Some(event) = hyprland::parse_event(&text)
                        && updates
                            .send_blocking(SessionUpdate::Event { session, event })
                            .is_err()
                    {
                        return Ok(());
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Report a lost connection and sleep before the next attempt.
///
/// The bar shows `reconnecting` while the retry budget lasts and `offline`
/// after it. The worker keeps trying either way, because a compositor
/// restart takes longer than any fixed budget.
///
/// Returns false when the worker must stop.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
fn report_and_wait(
    updates: &Sender<SessionUpdate>,
    stop: &AtomicBool,
    current_session: &AtomicU64,
    session: u64,
    reason: Error,
    attempt: &mut u32,
) -> bool {
    // Invalidate the session before the view learns about the disconnect. Any
    // command that was already queued must not reach the compositor.
    current_session.store(0, Ordering::Release);
    let retrying = *attempt < MAX_RETRIES;
    let _ = updates.send_blocking(SessionUpdate::Disconnected {
        session,
        reason: reason.into(),
        retrying,
    });
    *attempt = (*attempt).saturating_add(1);

    // The backoff starts at 250 ms and doubles to a 4 second cap.
    let backoff = Duration::from_millis(250u64 << (*attempt - 1).min(4));
    let mut waited = Duration::ZERO;
    while waited < backoff {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
        waited += Duration::from_millis(50);
    }
    true
}

/// Read where the windows and layer surfaces are, and report each change.
///
/// The worker reads when it starts and on every wake: the event worker wakes
/// it for each compositor event, and the view when it needs the layout.
/// Hyprland sends no event when a window moves or changes size, so while
/// `poll` is set the worker also reads every [`SURFACE_POLL`].
#[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
fn surface_worker(
    config: SessionConfig,
    wake: mpsc::Receiver<()>,
    poll: Arc<AtomicBool>,
    updates: Sender<SessionUpdate>,
    stop: Arc<AtomicBool>,
) {
    let Some(paths) = config.paths.as_ref() else {
        return;
    };
    let mut reported = None;
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let layout = hyprland::fetch_surface_layout(paths).ok();
        if reported.as_ref() != Some(&layout) {
            reported = Some(layout.clone());
            if updates
                .send_blocking(SessionUpdate::SurfaceLayout { layout })
                .is_err()
            {
                return;
            }
        }
        let woken = if poll.load(Ordering::Acquire) {
            wake.recv_timeout(SURFACE_POLL)
        } else {
            wake.recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        if woken == Err(mpsc::RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
fn command_worker(
    config: SessionConfig,
    commands: Receiver<Command>,
    updates: Sender<SessionUpdate>,
    stop: Arc<AtomicBool>,
    current_session: Arc<AtomicU64>,
    dispatch_syntax: Arc<AtomicU8>,
) {
    let mut native_preview: Option<(u64, hyprland::NativeDragPreview)> = None;
    let mut drag_resize: Option<(u64, Option<hyprland::DragResize>)> = None;
    let mut border = None;
    loop {
        let Ok(command) = commands.recv_blocking() else {
            return;
        };
        if stop.load(Ordering::Acquire) {
            return;
        }

        // A command from an obsolete session must never reach the compositor.
        let live = current_session.load(Ordering::Acquire);
        match command {
            Command::FocusWorkspace {
                session,
                action,
                workspace,
            } => {
                let result: crate::Result<()> = if live != session {
                    Err(format!(
                        "the request belongs to session {session} but session {live} is live"
                    )
                    .into())
                } else {
                    match config.paths.as_ref() {
                        Some(paths) => {
                            let syntax = resolve_dispatch_syntax(paths, &dispatch_syntax);
                            hyprland::dispatch_workspace_compatible(
                                paths,
                                workspace.value(),
                                syntax,
                            )
                            .map_err(Error::from)
                        }
                        None => Err("HYPRLAND_INSTANCE_SIGNATURE is not set".into()),
                    }
                };

                if updates
                    .send_blocking(SessionUpdate::CommandFinished {
                        session,
                        action,
                        result: result.map_err(Failure::from),
                    })
                    .is_err()
                {
                    return;
                }
            }
            Command::ActivateWindow {
                session,
                action,
                address,
                toggle_dock,
            } => {
                let result: crate::Result<()> = if live != session {
                    Err(format!(
                        "the request belongs to session {session} but session {live} is live"
                    )
                    .into())
                } else {
                    match config.paths.as_ref() {
                        Some(paths) => {
                            let syntax = resolve_dispatch_syntax(paths, &dispatch_syntax);
                            if toggle_dock {
                                hyprland::toggle_dock_window(paths, &address, syntax)
                            } else {
                                hyprland::dispatch_activate_window_compatible(
                                    paths, &address, syntax,
                                )
                            }
                            .map_err(Error::from)
                        }
                        None => Err("HYPRLAND_INSTANCE_SIGNATURE is not set".into()),
                    }
                };

                if updates
                    .send_blocking(SessionUpdate::CommandFinished {
                        session,
                        action,
                        result: result.map_err(Failure::from),
                    })
                    .is_err()
                {
                    return;
                }
            }
            Command::PreviewDragWindow {
                session,
                drag,
                address,
                elasticity,
                immediate,
            } => {
                if live != session
                    || native_preview
                        .as_ref()
                        .is_some_and(|(active, _)| *active == drag)
                {
                    continue;
                }
                drop(native_preview.take());
                if let Some(paths) = config.paths.as_ref() {
                    match hyprland::NativeDragPreview::start(paths, &address, elasticity, immediate)
                    {
                        Ok(preview) => native_preview = Some((drag, preview)),
                        Err(error) => {
                            warn!("could not start native drag preview: {error}")
                        }
                    }
                }
            }
            Command::ShrinkDragWindow {
                session,
                drag,
                address,
                pointer,
                progress,
            } => {
                if live != session {
                    continue;
                }
                if drag_resize
                    .as_ref()
                    .is_none_or(|(active, _)| *active != drag)
                {
                    drop(drag_resize.take());
                    let resize = config
                        .paths
                        .as_ref()
                        .filter(|paths| {
                            resolve_dispatch_syntax(paths, &dispatch_syntax) == DispatchSyntax::Lua
                        })
                        .and_then(|paths| {
                            match hyprland::DragResize::start(paths, &address, pointer) {
                                Ok(resize) => resize,
                                Err(error) => {
                                    warn!("could not prepare drag window resize: {error}");
                                    None
                                }
                            }
                        });
                    drag_resize = Some((drag, resize));
                }
                if let Some((_, resize)) = &mut drag_resize
                    && let Some(active) = resize.as_mut()
                    && let Err(error) = active.set_progress(progress, pointer)
                {
                    warn!("could not shrink drag window: {error}");
                    *resize = None;
                }
            }
            Command::RestoreDragWindow { drag, pointer } => {
                if native_preview
                    .as_ref()
                    .is_some_and(|(active, _)| *active == drag)
                {
                    drop(native_preview.take());
                }
                if drag_resize
                    .as_ref()
                    .is_some_and(|(active, _)| *active == drag)
                    && let Some((_, Some(mut resize))) = drag_resize.take()
                    && let Some(pointer) = pointer
                    && let Err(error) = resize.set_progress(0., pointer)
                {
                    warn!("could not restore drag window at the pointer: {error}");
                }
            }
            Command::DropWindow {
                session,
                address,
                workspace,
            } => {
                drop(native_preview.take());
                drop(drag_resize.take());
                if live == session
                    && let Some(paths) = config.paths.as_ref()
                {
                    let syntax = resolve_dispatch_syntax(paths, &dispatch_syntax);
                    if let Err(error) = hyprland::move_window_to_workspace(
                        paths,
                        &address,
                        workspace.value(),
                        syntax,
                    ) && updates
                        .send_blocking(SessionUpdate::WorkspaceDropFailed {
                            session,
                            reason: Error::from(error).into(),
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Command::RefreshDragLayout { session, drag } => {
                if live == session
                    && let Some(paths) = config.paths.as_ref()
                {
                    match hyprland::fetch_workspace_rectangles(paths) {
                        Ok(rectangles) => {
                            if updates
                                .send_blocking(SessionUpdate::WorkspaceDragLayout {
                                    session,
                                    drag,
                                    rectangles,
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                        // The view asks once for each drag.
                        Err(error) => warn!(
                            "could not read where the windows are for workspace drag {drag}, so its cards stay empty: {error}"
                        ),
                    }
                }
            }
            Command::RefreshWorkspaceFocus { session, workspace } => {
                if live == session
                    && let Some(paths) = config.paths.as_ref()
                    && let Ok(address) =
                        hyprland::focused_address_on_workspace(paths, workspace.value())
                    && updates
                        .send_blocking(SessionUpdate::WorkspaceFocus {
                            session,
                            workspace,
                            address,
                        })
                        .is_err()
                {
                    return;
                }
            }
            Command::RefreshMonitors { session } => {
                let monitors: crate::Result<Vec<Monitor>> = if live != session {
                    Err(format!(
                        "the monitor refresh belongs to session {session} but session {live} is live"
                    )
                    .into())
                } else {
                    match config.paths.as_ref() {
                        Some(paths) => hyprland::fetch_monitors(paths).map_err(Error::from),
                        None => Err("HYPRLAND_INSTANCE_SIGNATURE is not set".into()),
                    }
                };

                if updates
                    .send_blocking(SessionUpdate::MonitorSnapshot {
                        session,
                        monitors: monitors.map_err(Failure::from),
                    })
                    .is_err()
                {
                    return;
                }
            }
            Command::WallpaperBorder {
                session,
                accent,
                done,
            } => {
                if live == session
                    && let Some(paths) = config.paths.as_ref()
                {
                    let result: crate::Result<()> = if resolve_dispatch_syntax(
                        paths,
                        &dispatch_syntax,
                    ) == DispatchSyntax::Lua
                    {
                        hyprland::update_wallpaper_borders(paths, accent, &mut border)
                            .map_err(Error::from)
                    } else {
                        Err("Wallpaper borders require Hyprland Lua configuration".into())
                    };
                    if let Err(error) = result {
                        let _ = updates.try_send(SessionUpdate::WallpaperBorderFailed {
                            session,
                            reason: error.into(),
                        });
                    }
                }
                if let Some(done) = done {
                    let _ = done.try_send(());
                }
            }
            Command::SwitchKeyboardLayout { session } => {
                let result: crate::Result<hyprland::KeyboardLayout> = if live != session {
                    Err(format!(
                        "the request belongs to session {session} but session {live} is live"
                    )
                    .into())
                } else {
                    match config.paths.as_ref() {
                        Some(paths) => hyprland::switch_keyboard_layout(paths).map_err(Error::from),
                        None => Err("HYPRLAND_INSTANCE_SIGNATURE is not set".into()),
                    }
                };

                if updates
                    .send_blocking(SessionUpdate::KeyboardLayoutChanged {
                        session,
                        result: result.map_err(Failure::from),
                    })
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

// region:    --- Tests

#[cfg(test)]
pub(crate) mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        path::PathBuf,
        sync::{atomic::AtomicUsize, mpsc},
        time::Instant,
    };

    #[test]
    fn test_services_session_switch_keyboard_layout_cycles_devices_and_confirms_main_layout()
    -> Result<()> {
        // -- Setup & Fixtures
        let fixture = Fixture::start()?;
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();
        assert!(matches!(recv(&updates)?, SessionUpdate::Connected { .. }));
        let SessionUpdate::Snapshot {
            session: session_id,
            snapshot,
        } = recv(&updates)?
        else {
            panic!("expected compositor snapshot");
        };
        assert_eq!(
            snapshot
                .keyboard_layout
                .ok_or("Should have a keyboard layout")?
                .layout,
            "de"
        );

        // -- Exec
        session.switch_keyboard_layout(session_id)?;

        // -- Check
        let SessionUpdate::KeyboardLayoutChanged { session, result } = recv(&updates)? else {
            panic!("expected keyboard readback");
        };
        assert_eq!(session, session_id);
        assert_eq!(result?.layout, "us");

        Ok(())
    }

    #[test]
    fn test_services_session_start_subscribes_then_snapshots_then_streams_events() -> Result<()> {
        // -- Setup & Fixtures
        let mut fixture = Fixture::start()?;

        // -- Exec
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();

        // -- Check
        // The runtime subscribes before it takes the snapshot.
        fixture.subscription()?;

        let first = recv(&updates)?;
        assert!(
            matches!(first, SessionUpdate::Connected { .. }),
            "{first:?}"
        );
        let SessionUpdate::Connected {
            session: session_id,
        } = first
        else {
            unreachable!()
        };

        match recv(&updates)? {
            SessionUpdate::Snapshot { session, snapshot } => {
                assert_eq!(session, session_id);
                assert_eq!(snapshot.workspaces.len(), 1);
                assert_eq!(snapshot.monitors[0].name, "WAYLAND-1");
            }
            other => panic!("expected a snapshot, got {other:?}"),
        }

        let requests = (0..5)
            .map(|_| fixture.next_request())
            .collect::<Result<Vec<_>>>()?;
        assert!(requests.contains(&"j/workspaces".to_owned()));
        assert!(requests.contains(&"j/monitors".to_owned()));
        assert!(requests.contains(&"j/activewindow".to_owned()));

        fixture.send_event("workspacev2>>3,3")?;
        match recv(&updates)? {
            SessionUpdate::Event {
                session,
                event: Event::WorkspaceActivated { id, name },
            } => {
                assert_eq!(session, session_id);
                assert_eq!(id, Some(3));
                assert_eq!(name, "3");
            }
            other => panic!("expected a workspace event, got {other:?}"),
        }

        assert!(
            session
                .focus_workspace(session_id, ActionId::new(7), WorkspaceId::new(3))
                .is_ok()
        );
        // The command worker reads the compositor version before it dispatches.
        assert_eq!(fixture.next_request()?, "j/devices");
        assert_eq!(fixture.next_request()?, "j/version");
        assert_eq!(fixture.next_request()?, "dispatch workspace 3");
        match recv(&updates)? {
            SessionUpdate::CommandFinished {
                session,
                action,
                result,
            } => {
                assert_eq!(session, session_id);
                assert_eq!(action, ActionId::new(7));
                assert_eq!(result, Ok(()));
            }
            other => panic!("expected a command result, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn test_services_session_surface_worker_reads_on_events_and_requests_and_polls_only_when_asked()
    -> Result<()> {
        // -- Setup & Fixtures
        // Longer than a read in flight takes to reach the fixture.
        let settle = Duration::from_millis(150);
        let three_polls = 3 * SURFACE_POLL;
        let mut fixture = Fixture::start()?;
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();
        while !matches!(recv(&updates)?, SessionUpdate::Snapshot { .. }) {}
        // The worker reads when it starts and when the compositor connects.
        thread::sleep(settle);
        let started = fixture.surface_reads();

        // -- Exec & Check
        // No timer runs until the view asks for one.
        thread::sleep(three_polls);
        assert_eq!(fixture.surface_reads(), started);

        // A layer surface maps. The view does not take this event.
        fixture.send_event("openlayer>>rshell-launcher")?;
        fixture.wait_for_surface_reads(started + 1)?;
        // The view needs the layout.
        session.refresh_surfaces();
        fixture.wait_for_surface_reads(started + 2)?;
        thread::sleep(settle);
        assert_eq!(fixture.surface_reads(), started + 2);

        // The view asks for the timer: one read at once and one each poll.
        session.poll_surfaces(true);
        thread::sleep(three_polls + settle);
        let polled = fixture.surface_reads() - (started + 2);
        assert!((3..=5).contains(&polled), "{polled} reads in three polls");

        // The view turns it off again.
        session.poll_surfaces(false);
        thread::sleep(settle);
        let stopped = fixture.surface_reads();
        thread::sleep(three_polls);
        assert_eq!(fixture.surface_reads(), stopped);

        Ok(())
    }

    #[test]
    fn test_services_session_focus_workspace_lua_compositor_receives_lua_dispatcher() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut fixture = Fixture::start_with_version("0.57.2")?;
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();

        fixture.subscription()?;
        let first = recv(&updates)?;
        let SessionUpdate::Connected {
            session: session_id,
        } = first
        else {
            panic!("expected a connection, got {first:?}");
        };
        match recv(&updates)? {
            SessionUpdate::Snapshot { .. } => {}
            other => panic!("expected a snapshot, got {other:?}"),
        }
        // The snapshot queries arrive before the version query.
        for _ in 0..5 {
            fixture.next_request()?;
        }

        // -- Exec
        assert!(
            session
                .focus_workspace(session_id, ActionId::new(9), WorkspaceId::new(5))
                .is_ok()
        );

        // -- Check
        assert_eq!(fixture.next_request()?, "j/devices");
        assert_eq!(fixture.next_request()?, "j/version");
        assert_eq!(
            fixture.next_request()?,
            "dispatch hl.dsp.focus({ workspace = 5 })"
        );
        match recv(&updates)? {
            SessionUpdate::CommandFinished { result, .. } => {
                assert_eq!(result, Ok(()));
            }
            other => panic!("expected a command result, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_session_focus_workspace_rejected_command_is_reported() -> Result<()> {
        // -- Setup & Fixtures
        let mut fixture = Fixture::start_rejecting_commands()?;
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();

        fixture.subscription()?;
        let first = recv(&updates)?;
        let SessionUpdate::Connected {
            session: session_id,
        } = first
        else {
            panic!("expected a connection, got {first:?}");
        };
        match recv(&updates)? {
            SessionUpdate::Snapshot { .. } => {}
            other => panic!("expected a snapshot, got {other:?}"),
        }
        for _ in 0..5 {
            fixture.next_request()?;
        }

        // -- Exec
        assert!(
            session
                .focus_workspace(session_id, ActionId::new(3), WorkspaceId::new(7))
                .is_ok()
        );

        // -- Check
        assert_eq!(fixture.next_request()?, "j/devices");
        assert_eq!(fixture.next_request()?, "j/version");
        assert_eq!(fixture.next_request()?, "dispatch workspace 7");
        match recv(&updates)? {
            SessionUpdate::CommandFinished { result, .. } => {
                assert_eq!(
                    result.map_err(|failure| failure.to_string()),
                    Err("hyprland ipc protocol error: invalid workspace".to_owned())
                );
            }
            other => panic!("expected a command result, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_session_focus_workspace_queued_after_disconnect_is_rejected() -> Result<()> {
        // -- Setup & Fixtures
        let mut fixture = Fixture::start()?;
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();

        fixture.subscription()?;
        let first = recv(&updates)?;
        let SessionUpdate::Connected {
            session: session_id,
        } = first
        else {
            panic!("expected a connection, got {first:?}");
        };
        match recv(&updates)? {
            SessionUpdate::Snapshot { .. } => {}
            other => panic!("expected a snapshot, got {other:?}"),
        }
        for _ in 0..5 {
            fixture.next_request()?;
        }

        fixture.disconnect_event_stream();
        match recv(&updates)? {
            SessionUpdate::Disconnected { session, .. } => assert_eq!(session, session_id),
            other => panic!("expected a disconnect, got {other:?}"),
        }

        // -- Exec
        assert!(
            session
                .focus_workspace(session_id, ActionId::new(4), WorkspaceId::new(8))
                .is_ok()
        );

        // -- Check
        match recv(&updates)? {
            SessionUpdate::CommandFinished {
                session,
                action,
                result,
            } => {
                assert_eq!(session, session_id);
                assert_eq!(action, ActionId::new(4));
                assert!(result.is_err());
            }
            other => panic!("expected a command result, got {other:?}"),
        }
        let _ = fixture.requests.try_recv();

        Ok(())
    }

    #[test]
    fn test_services_session_start_reports_unavailable_without_instance() -> Result<()> {
        // -- Exec
        let session = Session::start(SessionConfig { paths: None })?;
        let updates = session.receiver();

        // -- Check
        match recv(&updates)? {
            SessionUpdate::Disconnected {
                reason, retrying, ..
            } => {
                assert!(reason.to_string().contains("HYPRLAND_INSTANCE_SIGNATURE"));
                assert!(!retrying);
            }
            other => panic!("expected an unavailable status, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn test_services_session_command_worker_reports_command_failure() -> Result<()> {
        // -- Setup & Fixtures
        let (command_tx, command_rx) = unbounded();
        let (update_tx, update_rx) = unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let current_session = Arc::new(AtomicU64::new(1));
        let dispatch_syntax = Arc::new(AtomicU8::new(SYNTAX_UNKNOWN));
        thread::Builder::new().spawn(move || {
            command_worker(
                SessionConfig { paths: None },
                command_rx,
                update_tx,
                stop,
                current_session,
                dispatch_syntax,
            )
        })?;

        // -- Exec
        command_tx.send_blocking(Command::FocusWorkspace {
            session: 1,
            action: ActionId::new(2),
            workspace: WorkspaceId::new(4),
        })?;

        // -- Check
        match update_rx.recv_blocking()? {
            SessionUpdate::CommandFinished { result, .. } => {
                assert!(result.is_err());
            }
            other => panic!("expected a command result, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn test_services_session_command_worker_refresh_drag_layout_failure_is_logged() -> Result<()> {
        // -- Setup & Fixtures
        crate::services::test_log::start();
        // No compositor listens under this root.
        let root = std::env::temp_dir().join(format!("rsfx{}-no-compositor", std::process::id()));
        let (commands, updates) = spawn_command_worker(SocketPaths::new(&root, "fixture"), 4)?;
        // Only this test's records carry this drag.
        let drag = 7_301_946;

        // -- Exec
        commands.send_blocking(Command::RefreshDragLayout { session: 4, drag })?;
        // The worker takes its commands in order, so the layout request has
        // failed once this later one is answered.
        commands.send_blocking(Command::SwitchKeyboardLayout { session: 4 })?;
        let answered = updates.recv_blocking()?;

        // -- Check
        assert!(
            matches!(answered, SessionUpdate::KeyboardLayoutChanged { .. }),
            "{answered:?}"
        );
        let warnings = crate::services::test_log::warnings_with(&format!("drag {drag}"));
        assert_eq!(warnings.len(), 1, "{warnings:?}");

        Ok(())
    }

    #[test]
    fn test_services_session_activate_window_sends_legacy_dispatch_request() -> Result<()> {
        // -- Setup & Fixtures
        let mut fixture = Fixture::start()?;
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();

        fixture.subscription()?;
        let first = recv(&updates)?;
        let SessionUpdate::Connected {
            session: session_id,
        } = first
        else {
            panic!("expected a connection, got {first:?}");
        };
        match recv(&updates)? {
            SessionUpdate::Snapshot { .. } => {}
            other => panic!("expected a snapshot, got {other:?}"),
        }
        for _ in 0..5 {
            fixture.next_request()?;
        }
        let address = "0x55d1c3f0a2a0";

        // -- Exec
        assert!(
            session
                .activate_window(session_id, ActionId::new(11), address.to_owned(), false)
                .is_ok()
        );

        // -- Check
        assert_eq!(fixture.next_request()?, "j/devices");
        assert_eq!(fixture.next_request()?, "j/version");
        assert_eq!(
            fixture.next_request()?,
            format!("dispatch focuswindow address:{address}")
        );
        match recv(&updates)? {
            SessionUpdate::CommandFinished {
                session,
                action,
                result,
            } => {
                assert_eq!(session, session_id);
                assert_eq!(action, ActionId::new(11));
                assert_eq!(result, Ok(()));
            }
            other => panic!("expected a command result, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_session_native_drag_preview_sends_one_target_and_one_reset() -> Result<()> {
        // -- Setup & Fixtures
        let fixture = Fixture::start()?;
        let paths = fixture.paths();

        // -- Exec & Check
        assert!(hyprland::supports_native_drag_preview(&paths)?);
        assert_eq!(fixture.next_request()?, "rshell-drag-preview-version");

        let preview = hyprland::NativeDragPreview::start(&paths, "0xabc", 50, false)?;
        assert_eq!(
            fixture.next_request()?,
            "rshell-drag-preview 0xabc 0.3 0.5 0"
        );
        drop(preview);
        assert_eq!(fixture.next_request()?, "rshell-drag-preview 0xabc 1 0.5 0");

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn test_services_session_command_worker_preview_drag_window_starts_once_per_entry() -> Result<()>
    {
        // -- Setup & Fixtures
        let fixture = Fixture::start()?;
        let (commands, _updates) = spawn_command_worker(fixture.paths(), 1)?;

        // -- Exec & Check
        commands.send_blocking(preview_drag_window(1, 7))?;
        assert_eq!(
            fixture.next_request()?,
            "rshell-drag-preview 0xabc 0.3 0.5 0"
        );

        // The pointer stays in the pane, so the worker sends nothing more
        // until the pointer leaves.
        commands.send_blocking(preview_drag_window(1, 7))?;
        commands.send_blocking(Command::RestoreDragWindow {
            drag: 7,
            pointer: Some([10., 10.]),
        })?;
        assert_eq!(fixture.next_request()?, "rshell-drag-preview 0xabc 1 0.5 0");

        // Entering the pane again starts a new preview.
        commands.send_blocking(preview_drag_window(1, 7))?;
        assert_eq!(
            fixture.next_request()?,
            "rshell-drag-preview 0xabc 0.3 0.5 0"
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn test_services_session_command_worker_preview_drag_window_ignores_stale_requests()
    -> Result<()> {
        // -- Setup & Fixtures
        let fixture = Fixture::start()?;
        let (commands, _updates) = spawn_command_worker(fixture.paths(), 1)?;

        // -- Exec & Check
        // A preview from an obsolete session never reaches the compositor.
        commands.send_blocking(preview_drag_window(2, 7))?;
        commands.send_blocking(Command::RefreshDragLayout {
            session: 1,
            drag: 7,
        })?;
        assert_eq!(fixture.next_request()?, "j/monitors");
        assert_eq!(fixture.next_request()?, "j/clients");

        // A restore for an earlier drag leaves the current preview alone.
        commands.send_blocking(preview_drag_window(1, 8))?;
        assert_eq!(
            fixture.next_request()?,
            "rshell-drag-preview 0xabc 0.3 0.5 0"
        );
        commands.send_blocking(Command::RestoreDragWindow {
            drag: 7,
            pointer: None,
        })?;
        commands.send_blocking(Command::RefreshDragLayout {
            session: 1,
            drag: 8,
        })?;
        assert_eq!(fixture.next_request()?, "j/monitors");

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn test_services_session_command_worker_drop_window_resets_preview_before_move() -> Result<()> {
        // -- Setup & Fixtures
        let fixture = Fixture::start_with_options("0.57.1", false, true)?;
        let (commands, _updates) = spawn_command_worker(fixture.paths(), 1)?;
        commands.send_blocking(preview_drag_window(1, 7))?;
        assert_eq!(
            fixture.next_request()?,
            "rshell-drag-preview 0xabc 0.3 0.5 0"
        );

        // -- Exec
        commands.send_blocking(Command::DropWindow {
            session: 1,
            address: "0xabc".to_owned(),
            workspace: WorkspaceId::new(2),
        })?;

        // -- Check
        assert_eq!(fixture.next_request()?, "rshell-drag-preview 0xabc 1 0.5 0");
        assert_eq!(fixture.next_request()?, "j/version");
        assert_eq!(fixture.next_request()?, "j/clients");
        assert_eq!(
            fixture.next_request()?,
            r#"dispatch hl.dsp.window.move({ workspace = "2", window = "address:0xabc", follow = false })"#
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn test_services_session_command_worker_restore_drag_window_keeps_grab_offset() -> Result<()> {
        // -- Setup & Fixtures
        // The window sits at the origin, and the drag holds it 100 × 50 px in.
        let fixture = Fixture::start_with_options("0.57.1", false, true)?;
        let (commands, _updates) = spawn_command_worker(fixture.paths(), 1)?;
        commands.send_blocking(Command::ShrinkDragWindow {
            session: 1,
            drag: 7,
            address: "0xabc".to_owned(),
            pointer: [100., 50.],
            progress: 1.,
        })?;
        assert_eq!(fixture.next_request()?, "j/version");
        assert_eq!(fixture.next_request()?, "j/clients");
        assert_eq!(
            fixture.next_request()?,
            r#"[[BATCH]]dispatch hl.dsp.window.resize({ x = 220, y = 132, window = "address:0xabc" });dispatch hl.dsp.window.move({ x = 0, y = 0, window = "address:0xabc" })"#
        );

        // -- Exec
        commands.send_blocking(Command::RestoreDragWindow {
            drag: 7,
            pointer: Some([300., 150.]),
        })?;
        commands.send_blocking(Command::RefreshDragLayout {
            session: 1,
            drag: 7,
        })?;

        // -- Check
        // The full size comes back with the window still 100 × 50 px from the
        // pointer, and nothing restores it a second time.
        assert_eq!(
            fixture.next_request()?,
            r#"[[BATCH]]dispatch hl.dsp.window.resize({ x = 1000, y = 600, window = "address:0xabc" });dispatch hl.dsp.window.move({ x = 200, y = 100, window = "address:0xabc" })"#
        );
        assert_eq!(fixture.next_request()?, "j/monitors");

        Ok(())
    }

    #[test]
    fn test_services_session_drag_resize_restores_size_before_window_moves() -> Result<()> {
        // -- Setup & Fixtures
        let fixture = Fixture::start_with_options("0.57.1", false, true)?;
        let paths = fixture.paths();

        // -- Exec & Check
        let mut resized = hyprland::DragResize::start(&paths, "0xabc", [0., 0.])?
            .ok_or("Should start a drag resize")?;
        assert_eq!(fixture.next_request()?, "j/clients");
        resized.set_progress(0.5, [100., 50.])?;
        assert_eq!(
            fixture.next_request()?,
            r#"[[BATCH]]dispatch hl.dsp.window.resize({ x = 610, y = 366, window = "address:0xabc" });dispatch hl.dsp.window.move({ x = 100, y = 50, window = "address:0xabc" })"#
        );
        resized.set_progress(1.05, [100., 50.])?;
        assert_eq!(
            fixture.next_request()?,
            r#"[[BATCH]]dispatch hl.dsp.window.resize({ x = 209, y = 125, window = "address:0xabc" });dispatch hl.dsp.window.move({ x = 100, y = 50, window = "address:0xabc" })"#
        );
        resized.set_progress(1.0, [100., 50.])?;
        assert_eq!(
            fixture.next_request()?,
            r#"[[BATCH]]dispatch hl.dsp.window.resize({ x = 220, y = 132, window = "address:0xabc" });dispatch hl.dsp.window.move({ x = 100, y = 50, window = "address:0xabc" })"#
        );

        drop(resized);
        assert_eq!(fixture.next_request()?, "j/clients");
        assert_eq!(
            fixture.next_request()?,
            r#"dispatch hl.dsp.window.resize({ x = 1000, y = 600, window = "address:0xabc" })"#
        );

        hyprland::move_window_to_workspace(&paths, "0xabc", 2, DispatchSyntax::Lua)?;
        assert_eq!(fixture.next_request()?, "j/clients");
        assert_eq!(
            fixture.next_request()?,
            r#"dispatch hl.dsp.window.move({ workspace = "2", window = "address:0xabc", follow = false })"#
        );

        Ok(())
    }

    #[test]
    fn test_services_session_toggle_dock_window_hides_focused_and_restores_on_active_workspace()
    -> Result<()> {
        // -- Setup & Fixtures
        let fixture = Fixture::start_with_options("0.57.1", false, true)?;
        let paths = fixture.paths();
        let syntax = DispatchSyntax::Lua;

        // -- Exec & Check
        assert_eq!(hyprland::focused_address_on_workspace(&paths, 2)?, None);
        assert_eq!(fixture.next_request()?, "j/activewindow");
        assert_eq!(
            hyprland::focused_address_on_workspace(&paths, 1)?.as_deref(),
            Some("0xabc")
        );
        assert_eq!(fixture.next_request()?, "j/activewindow");

        hyprland::toggle_dock_window(&paths, "0xabc", syntax)?;
        assert_eq!(fixture.next_request()?, "j/clients");
        assert_eq!(fixture.next_request()?, "j/activewindow");
        assert_eq!(
            fixture.next_request()?,
            r#"dispatch hl.dsp.window.move({ workspace = "special:rshell-minimized", window = "address:0xabc", follow = false })"#
        );

        hyprland::toggle_dock_window(&paths, "0xabc", syntax)?;
        assert_eq!(fixture.next_request()?, "j/clients");
        assert_eq!(fixture.next_request()?, "j/activeworkspace");
        assert_eq!(
            fixture.next_request()?,
            r#"dispatch hl.dsp.window.move({ workspace = "1", window = "address:0xabc", follow = false })"#
        );
        assert_eq!(
            fixture.next_request()?,
            r#"dispatch hl.dsp.focus({ window = "address:0xabc" })"#
        );

        Ok(())
    }

    #[test]
    fn test_services_session_activate_window_uses_lua_syntax_for_057() -> Result<()> {
        // -- Setup & Fixtures
        let mut fixture = Fixture::start_with_version("0.57.2")?;
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();

        fixture.subscription()?;
        let first = recv(&updates)?;
        let SessionUpdate::Connected {
            session: session_id,
        } = first
        else {
            panic!("expected a connection, got {first:?}");
        };
        match recv(&updates)? {
            SessionUpdate::Snapshot { .. } => {}
            other => panic!("expected a snapshot, got {other:?}"),
        }
        for _ in 0..5 {
            fixture.next_request()?;
        }
        let address = "0x55d1c3f0a2a0";

        // -- Exec
        assert!(
            session
                .activate_window(session_id, ActionId::new(12), address.to_owned(), false)
                .is_ok()
        );

        // -- Check
        assert_eq!(fixture.next_request()?, "j/devices");
        assert_eq!(fixture.next_request()?, "j/version");
        assert_eq!(
            fixture.next_request()?,
            format!("dispatch hl.dsp.focus({{ window = \"address:{address}\" }})")
        );
        match recv(&updates)? {
            SessionUpdate::CommandFinished { result, .. } => {
                assert_eq!(result, Ok(()));
            }
            other => panic!("expected a command result, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_session_activate_window_rejected_after_disconnect() -> Result<()> {
        // -- Setup & Fixtures
        let mut fixture = Fixture::start()?;
        let session = Session::start(SessionConfig {
            paths: Some(fixture.paths()),
        })?;
        let updates = session.receiver();

        fixture.subscription()?;
        let first = recv(&updates)?;
        let SessionUpdate::Connected {
            session: session_id,
        } = first
        else {
            panic!("expected a connection, got {first:?}");
        };
        match recv(&updates)? {
            SessionUpdate::Snapshot { .. } => {}
            other => panic!("expected a snapshot, got {other:?}"),
        }
        for _ in 0..5 {
            fixture.next_request()?;
        }

        fixture.disconnect_event_stream();
        match recv(&updates)? {
            SessionUpdate::Disconnected { session, .. } => assert_eq!(session, session_id),
            other => panic!("expected a disconnect, got {other:?}"),
        }

        // -- Exec
        assert!(
            session
                .activate_window(
                    session_id,
                    ActionId::new(13),
                    "0xdeadbeef".to_owned(),
                    false
                )
                .is_ok()
        );

        // -- Check
        match recv(&updates)? {
            SessionUpdate::CommandFinished {
                session,
                action,
                result,
            } => {
                assert_eq!(session, session_id);
                assert_eq!(action, ActionId::new(13));
                assert!(result.is_err());
            }
            other => panic!("expected a command result, got {other:?}"),
        }
        let _ = fixture.requests.try_recv();

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn test_services_session_command_worker_rejects_activate_window_without_instance() -> Result<()>
    {
        // -- Setup & Fixtures
        let (command_tx, command_rx) = unbounded();
        let (update_tx, update_rx) = unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let current_session = Arc::new(AtomicU64::new(1));
        let dispatch_syntax = Arc::new(AtomicU8::new(SYNTAX_UNKNOWN));
        thread::Builder::new().spawn(move || {
            command_worker(
                SessionConfig { paths: None },
                command_rx,
                update_tx,
                stop,
                current_session,
                dispatch_syntax,
            )
        })?;

        // -- Exec
        command_tx.send_blocking(Command::ActivateWindow {
            session: 1,
            action: ActionId::new(14),
            address: "0x55d1c3f0a2a0".to_owned(),
            toggle_dock: false,
        })?;

        // -- Check
        match update_rx.recv_blocking()? {
            SessionUpdate::CommandFinished { result, .. } => {
                assert!(result.is_err());
            }
            other => panic!("expected a command result, got {other:?}"),
        }

        Ok(())
    }

    // -- Test Support

    const WORKSPACES: &str = r#"[{"id":1,"name":"1","monitor":"WAYLAND-1","windows":0}]"#;
    const MONITORS: &str = r#"[{"id":0,"name":"WAYLAND-1","focused":true,"x":0,"y":0,"width":1280,"height":720,"scale":1,"activeWorkspace":{"id":1}}]"#;
    const DEVICES: &str = r#"{"keyboards":[{"name":"at-translated-set-2-keyboard","main":false,"activeKeymap":"us"},{"name":"main-keyboard","main":true,"activeKeymap":"de","layout":"de,us"}]}"#;
    const ACTIVE_WORKSPACE: &str = r#"{"id":1,"name":"1","monitor":"WAYLAND-1"}"#;
    const CLIENTS: &str = r#"[]"#;
    const ACTIVE_WINDOW: &str = r#"{}"#;

    /// A minimal Hyprland fixture: a command socket that answers the five
    /// snapshot queries and a live event stream that the test drives.
    ///
    /// It counts the surface layout requests and leaves them unanswered, so
    /// `requests` lists only what the event and command workers asked.
    pub(crate) struct Fixture {
        root: PathBuf,
        requests: mpsc::Receiver<String>,
        surface_reads: Arc<AtomicUsize>,
        accepted: mpsc::Receiver<UnixStream>,
        event_stream: Option<UnixStream>,
        stop: Arc<AtomicBool>,
    }

    impl Fixture {
        pub(crate) fn start() -> Result<Self> {
            Self::start_with_options("0.56.1", false, false)
        }

        fn start_with_version(version: &str) -> Result<Self> {
            Self::start_with_options(version, false, false)
        }

        fn start_rejecting_commands() -> Result<Self> {
            Self::start_with_options("0.56.1", true, false)
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
        fn start_with_options(
            version: &str,
            reject_commands: bool,
            has_dock_window: bool,
        ) -> Result<Self> {
            // Unix socket paths are short. Keep the fixture root short too.
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "rsfx{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let base = root.join("hypr").join("fixture");
            std::fs::create_dir_all(&base)?;

            let event_listener = UnixListener::bind(base.join(".socket2.sock"))?;
            let command_listener = UnixListener::bind(base.join(".socket.sock"))?;

            let stop = Arc::new(AtomicBool::new(false));
            let (accepted_tx, accepted_rx) = mpsc::channel();

            {
                let stop = Arc::clone(&stop);
                thread::Builder::new().spawn(move || {
                    if let Ok((stream, _)) = event_listener.accept() {
                        let _ = accepted_tx.send(stream);
                    }
                    while !stop.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(20));
                    }
                })?;
            }

            let version = version.to_owned();
            let (request_tx, request_rx) = mpsc::channel();
            let surface_reads = Arc::new(AtomicUsize::new(0));
            {
                let stop = Arc::clone(&stop);
                let surface_reads = Arc::clone(&surface_reads);
                thread::Builder::new().spawn(move || {
                    let mut switched = false;
                    let mut minimized = false;
                    for connection in command_listener.incoming() {
                        if stop.load(Ordering::Acquire) {
                            return;
                        }
                        let Ok(mut connection) = connection else {
                            continue;
                        };
                        let mut request = String::new();
                        // A failed clone stops the fixture, so the test's next
                        // request times out.
                        let Ok(read_half) = connection.try_clone() else {
                            return;
                        };
                        let mut reader = BufReader::new(read_half);
                        let _ = reader.read_line(&mut request);
                        let request = request.trim().to_owned();
                        if request.starts_with("[[BATCH]]j/monitors;j/clients;j/layers;") {
                            surface_reads.fetch_add(1, Ordering::AcqRel);
                            continue;
                        }
                        let _ = request_tx.send(request.clone());

                        let reply: String = match request.as_str() {
                            "j/workspaces" => WORKSPACES.to_owned(),
                            "j/monitors" => MONITORS.to_owned(),
                            "j/clients" if has_dock_window => {
                                let workspace = if minimized {
                                    r#"{"id":-99,"name":"special:rshell-minimized"}"#
                                } else {
                                    r#"{"id":1,"name":"1"}"#
                                };
                                format!(
                                    r#"[{{"address":"0xabc","workspace":{workspace},"size":[1000,600],"floating":true}}]"#
                                )
                            }
                            "j/clients" => CLIENTS.to_owned(),
                            "j/devices" if switched => {
                                DEVICES.replace(r#""activeKeymap":"de""#, r#""activeKeymap":"us""#)
                            }
                            "j/devices" => DEVICES.to_owned(),
                            "switchxkblayout all next" => {
                                switched = true;
                                "ok".to_owned()
                            }
                            "j/activeworkspace" => ACTIVE_WORKSPACE.to_owned(),
                            "j/activewindow" if has_dock_window && !minimized => {
                                r#"{"address":"0xabc","workspace":{"id":1,"name":"1"}}"#.to_owned()
                            }
                            "j/activewindow" => ACTIVE_WINDOW.to_owned(),
                            "rshell-drag-preview-version" => "1".to_owned(),
                            request if request.starts_with("rshell-drag-preview ") => {
                                "ok".to_owned()
                            }
                            request
                                if request
                                    .starts_with("[[BATCH]]dispatch hl.dsp.window.resize(") =>
                            {
                                "okok".to_owned()
                            }
                            request if request.starts_with("dispatch hl.dsp.window.resize(") => {
                                "ok".to_owned()
                            }
                            request if request.starts_with("dispatch hl.dsp.window.move(") => {
                                minimized = request.contains("special:rshell-minimized");
                                "ok".to_owned()
                            }
                            "j/version" => format!("{{\"version\": \"{version}\"}}"),
                            request if request.starts_with("dispatch workspace ") => {
                                if reject_commands {
                                    "invalid workspace".to_owned()
                                } else {
                                    "ok".to_owned()
                                }
                            }
                            request if request.starts_with("dispatch hl.dsp.focus(") => {
                                if reject_commands {
                                    "invalid workspace".to_owned()
                                } else {
                                    "ok".to_owned()
                                }
                            }
                            request if request.starts_with("dispatch focuswindow ") => {
                                if reject_commands {
                                    "invalid window".to_owned()
                                } else {
                                    "ok".to_owned()
                                }
                            }
                            _ => String::new(),
                        };
                        let _ = connection.write_all(reply.as_bytes());
                        let _ = connection.flush();
                    }
                })?;
            }

            Ok(Self {
                root,
                requests: request_rx,
                surface_reads,
                accepted: accepted_rx,
                event_stream: None,
                stop,
            })
        }

        pub(crate) fn paths(&self) -> SocketPaths {
            SocketPaths::new(&self.root, "fixture")
        }

        /// How many times the surface worker has asked for the layout.
        pub(crate) fn surface_reads(&self) -> usize {
            self.surface_reads.load(Ordering::Acquire)
        }

        /// Wait until the surface worker has asked for the layout `count`
        /// times.
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
        fn wait_for_surface_reads(&self, count: usize) -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.surface_reads() < count {
                if Instant::now() > deadline {
                    let reads = self.surface_reads();
                    return Err(format!("Should read the layout {count} times, not {reads}").into());
                }
                thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }

        /// Wait until the runtime subscribed to the event stream.
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
        fn subscription(&mut self) -> Result<&mut UnixStream> {
            let stream = match self.event_stream.take() {
                Some(stream) => stream,
                None => self.accepted.recv_timeout(Duration::from_secs(5))?,
            };
            Ok(self.event_stream.insert(stream))
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
        fn send_event(&mut self, line: &str) -> Result<()> {
            let stream = self.subscription()?;
            stream.write_all(format!("{line}\n").as_bytes())?;
            stream.flush()?;
            Ok(())
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
        fn next_request(&self) -> Result<String> {
            Ok(self.requests.recv_timeout(Duration::from_secs(5))?)
        }

        /// Close the live event stream and remove its path so the runtime
        /// cannot reconnect during the stale-command check.
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
        fn disconnect_event_stream(&mut self) {
            let _ = std::fs::remove_file(self.root.join("hypr/fixture/.socket2.sock"));
            self.event_stream.take();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The next update of the event and command workers. The surface worker
    /// reports on its own schedule, so its updates are left out.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 7")]
    fn recv(receiver: &Receiver<SessionUpdate>) -> Result<SessionUpdate> {
        loop {
            let update = receiver.recv_blocking()?;
            if !matches!(update, SessionUpdate::SurfaceLayout { .. }) {
                return Ok(update);
            }
        }
    }

    /// Run a command worker against `paths` with session `live` current.
    ///
    /// Keep the update receiver alive: the worker stops when a send to it
    /// fails.
    fn spawn_command_worker(
        paths: SocketPaths,
        live: u64,
    ) -> Result<(Sender<Command>, Receiver<SessionUpdate>)> {
        let (command_tx, command_rx) = unbounded();
        let (update_tx, update_rx) = unbounded();
        thread::Builder::new().spawn(move || {
            command_worker(
                SessionConfig { paths: Some(paths) },
                command_rx,
                update_tx,
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicU64::new(live)),
                Arc::new(AtomicU8::new(SYNTAX_UNKNOWN)),
            )
        })?;
        Ok((command_tx, update_rx))
    }

    /// The pointer entered the drag pane while dragging window `0xabc`.
    fn preview_drag_window(session: u64, drag: u64) -> Command {
        Command::PreviewDragWindow {
            session,
            drag,
            address: "0xabc".to_owned(),
            elasticity: 50,
            immediate: false,
        }
    }
}

// endregion: --- Tests
