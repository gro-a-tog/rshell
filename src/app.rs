//! The rshell application root.
//!
//! `ShellApp` owns the confirmed compositor state, the Hyprland session
//! runtime, and the layer-shell bar surface. A normal launch opens one bar
//! surface on the preferred output. The ordinary window stays available as a
//! smoke path so the shell can be checked without a compositor.
//!
//! The state rules are strict:
//!
//! - The session runtime owns every socket. It runs on its own threads.
//! - `Coordinator` owns the confirmed state. Only compositor evidence changes
//!   the selected workspace or the focused window.
//! - A click sends a typed intent. The selection moves when the compositor
//!   confirms it.

use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, DisplayChanges, DisplayEvent, DisplayId, Entity,
    PlatformDisplay, Render, Subscription, Window, WindowBounds, WindowOptions, layer_shell,
    prelude::*, px, size,
};
use uuid::Uuid;

use crate::application::Coordinator;
use crate::capture::{CaptureController, CaptureOptions, CaptureStatus, CapturedFrame};
use crate::domain::{Action, ActionResult, SessionGeneration, ShellState, WindowId, WorkspaceId};
use crate::services::output_router::OutputRouter;
use crate::services::overview_state::OverviewCoordinator;
use crate::services::session::{Session, SessionConfig, SessionUpdate};
use crate::services::state_sync::{
    ConnectionStatus, SessionAvailability, apply_event, apply_monitors, apply_snapshot,
};
use crate::theme::{Tokens, materials};
use crate::top_bar;

/// Namespace of the bar's layer-shell surface.
const BAR_NAMESPACE: &str = "rshell-bar";

/// Environment variable that names the preferred Hyprland output.
const OUTPUT_ENV: &str = "RSHELL_OUTPUT";

/// How long the shell waits for the compositor before it opens the bar
/// without compositor information.
const BAR_OPEN_FALLBACK_MS: u64 = 750;

/// How often the capture polling task checks for new frames and statuses.
const CAPTURE_POLL_INTERVAL_MS: u64 = 50;

/// The output, display, and logical width that identify one bar surface.
#[derive(Clone, Debug, PartialEq)]
struct BarTarget {
    monitor_name: Option<String>,
    display_id: DisplayId,
    logical_width: f32,
}

/// The rshell application root.
pub struct ShellApp {
    tokens: Tokens,
    coordinator: Coordinator,
    session: Session,
    status: ConnectionStatus,
    availability: SessionAvailability,
    generation: SessionGeneration,
    time: String,
    overview: OverviewCoordinator,
    capture_controller: Option<CaptureController>,
    capture_target_address: Option<String>,
    bar_window: Option<AnyWindowHandle>,
    bar_target: Option<BarTarget>,
    bar_open_pending: bool,
    output_router: OutputRouter,
    monitor_refresh_in_flight: bool,
    monitor_refresh_needed: bool,
    preferred_output: Option<String>,
    _display_subscription: Subscription,
}

impl ShellApp {
    /// Build the application state and start the background runtime.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let tokens = Tokens::from_environment();
        let session = Session::start(SessionConfig::from_env());
        let updates = session.receiver();
        let time = top_bar::current_time();

        // The runtime sends typed updates. The view applies them on the GPUI
        // thread and ignores anything from an obsolete session.
        cx.spawn(async move |weak, cx| {
            while let Ok(update) = updates.recv().await {
                if weak
                    .update(cx, |shell, cx| shell.handle_update(update, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // The clock belongs to this entity. It wakes up on the next minute
        // boundary and updates the bar without any other owner.
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(top_bar::seconds_until_next_minute())
                    .await;
                if weak
                    .update(cx, |shell, cx| {
                        shell.time = top_bar::current_time();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // The bar opens as soon as the compositor reports its outputs, because
        // the snapshot also carries the output scale. A session without a
        // compositor still opens the bar after this delay.
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(BAR_OPEN_FALLBACK_MS))
                .await;
            let _ = weak.update(cx, |shell, cx| {
                if shell.bar_window.is_none() {
                    shell.sync_bar_output(cx);
                }
            });
        })
        .detach();

        let preferred_output = std::env::var(OUTPUT_ENV)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());

        let entity = cx.entity();
        let subscription = cx.observe_displays(move |event, cx| {
            entity.update(cx, |shell, cx| shell.handle_display_event(event, cx));
        });

        Self {
            tokens,
            coordinator: Coordinator::new(),
            session,
            status: ConnectionStatus::Connecting,
            availability: SessionAvailability::default(),
            generation: SessionGeneration::INITIAL,
            time,
            overview: OverviewCoordinator::new(),
            capture_controller: None,
            capture_target_address: None,
            bar_window: None,
            bar_target: None,
            bar_open_pending: false,
            output_router: OutputRouter::default(),
            monitor_refresh_in_flight: false,
            monitor_refresh_needed: false,
            preferred_output,
            _display_subscription: subscription,
        }
    }

    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    /// The confirmed compositor state.
    pub fn state(&self) -> &ShellState {
        self.coordinator.state()
    }

    /// The connection state shown in the status cluster.
    pub fn status(&self) -> &ConnectionStatus {
        &self.status
    }

    /// The most recent command failure shown in the status cluster.
    pub fn command_error(&self) -> Option<&str> {
        self.coordinator.last_error()
    }

    /// The workspace whose last request failed.
    pub fn failed_workspace(&self) -> Option<WorkspaceId> {
        match self.coordinator.last_failed_action() {
            Some(Action::FocusWorkspace(id)) => Some(*id),
            _ => None,
        }
    }

    /// The local wall-clock time as `HH:MM`.
    pub fn time(&self) -> &str {
        &self.time
    }

    /// Whether the overview panel is currently visible.
    pub fn overview_visible(&self) -> bool {
        self.overview.state().is_visible()
    }

    #[allow(dead_code)]
    /// Ask the compositor to focus a specific window by address.
    ///
    /// The confirmed selection does not move here. It moves when the
    /// compositor reports the new active window.
    pub fn request_window(&mut self, id: WindowId) -> bool {
        let Some(runtime_session) = self.availability.command_session() else {
            self.coordinator.record_failure(
                Action::ActivateWindow(id.clone()),
                "the compositor snapshot is not live",
            );
            return false;
        };

        let request = match self
            .coordinator
            .begin_action(Action::ActivateWindow(id.clone()))
        {
            Ok(request) => request,
            Err(_) => return false,
        };

        match self
            .session
            .activate_window(runtime_session, request.id, id.as_str().to_owned())
        {
            Ok(()) => true,
            Err(error) => {
                self.coordinator.apply_result(ActionResult::Failed {
                    action: request.id,
                    generation: request.generation,
                    message: error.to_string(),
                });
                false
            }
        }
    }

    /// Toggle the overview panel. Showing starts the per-window capture stream;
    /// hiding stops it and returns focus.
    pub fn toggle_overview(&mut self, cx: &mut Context<Self>) {
        if self.overview.state().is_visible() {
            self.hide_overview(cx);
        } else {
            self.show_overview(cx);
        }
    }

    /// Show the overview and start the capture stream for the first available
    /// toplevel.
    fn show_overview(&mut self, cx: &mut Context<Self>) {
        if self.capture_controller.is_some() {
            // Capture is already running; just mark the overview visible.
            self.overview.show_confirmed();
            cx.notify();
            return;
        }

        match CaptureController::start(CaptureOptions::default()) {
            Ok((controller, frames, statuses)) => {
                self.capture_controller = Some(controller);
                self.spawn_capture_polling(cx, frames, statuses);
            }
            Err(error) => {
                eprintln!("rshell: failed to start capture: {error}");
                self.coordinator.record_failure(
                    Action::ActivateWindow(WindowId::new("unknown")),
                    format!("capture start failed: {error}"),
                );
                return;
            }
        }

        self.overview.show_confirmed();
        cx.notify();
    }

    /// Hide the overview, stop the capture stream, and return focus.
    fn hide_overview(&mut self, cx: &mut Context<Self>) {
        self.capture_controller = None;
        self.capture_target_address = None;
        self.overview.hide_confirmed();
        cx.notify();
    }

    /// Accept a captured frame and store it as a live overview texture.
    fn accept_capture_frame(&mut self, frame: CapturedFrame, cx: &mut Context<Self>) {
        let Some(address) = self.capture_target_address.as_deref() else {
            return;
        };
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.overview.state_mut().update_texture(
            address.to_owned(),
            frame.width,
            frame.height,
            1.0,
            now_ms,
        );
        cx.notify();
    }

    /// Accept a capture status event. `TargetSelected` records the compositor
    /// address for the captured toplevel; `SourceClosed` stops the stream.
    fn accept_capture_status(&mut self, status: CaptureStatus, _cx: &mut Context<Self>) -> bool {
        match status {
            CaptureStatus::TargetSelected {
                app_id,
                title,
                identifier: _,
            } => {
                // Learn the Hyprland address from the confirmed snapshot by
                // matching app ID and title.
                let address = self.state().windows().find_map(|window| {
                    if window.app_id() == app_id.as_deref()
                        && window.title() == title.as_deref().unwrap_or("")
                    {
                        Some(window.id().as_str().to_owned())
                    } else {
                        None
                    }
                });
                self.capture_target_address = address;
                false
            }
            CaptureStatus::SourceClosed => {
                self.capture_controller = None;
                self.capture_target_address = None;
                false
            }
            CaptureStatus::Error(message) => {
                eprintln!("rshell: capture error: {message}");
                self.capture_controller = None;
                self.capture_target_address = None;
                false
            }
            _ => false,
        }
    }

    /// Start the background task that polls capture frames and statuses.
    fn spawn_capture_polling(
        &mut self,
        cx: &mut Context<Self>,
        frames: Receiver<CapturedFrame>,
        statuses: Receiver<CaptureStatus>,
    ) {
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(CAPTURE_POLL_INTERVAL_MS))
                    .await;

                while let Ok(frame) = frames.try_recv() {
                    if weak
                        .update(cx, |shell, cx| shell.accept_capture_frame(frame, cx))
                        .is_err()
                    {
                        return;
                    }
                }

                while let Ok(status) = statuses.try_recv() {
                    let should_stop = match weak
                        .update(cx, |shell, cx| shell.accept_capture_status(status, cx))
                    {
                        Ok(should_stop) => should_stop,
                        Err(_) => return,
                    };
                    if should_stop {
                        return;
                    }
                }
            }
        })
        .detach();
    }

    /// Ask the compositor to focus a workspace.
    ///
    /// The confirmed selection does not move here. It moves when the
    /// compositor reports the new active workspace.
    pub fn request_workspace(&mut self, id: WorkspaceId) -> bool {
        let Some(runtime_session) = self.availability.command_session() else {
            self.coordinator.record_failure(
                Action::FocusWorkspace(id),
                "the compositor snapshot is not live",
            );
            return false;
        };

        let request = match self.coordinator.begin_action(Action::FocusWorkspace(id)) {
            Ok(request) => request,
            Err(_) => return false,
        };

        match self
            .session
            .focus_workspace(runtime_session, request.id, id)
        {
            Ok(()) => true,
            Err(error) => {
                self.coordinator.apply_result(ActionResult::Failed {
                    action: request.id,
                    generation: request.generation,
                    message: error.to_string(),
                });
                false
            }
        }
    }

    /// Apply one update from the session runtime.
    fn handle_update(&mut self, update: SessionUpdate, cx: &mut Context<Self>) {
        match update {
            SessionUpdate::Connected { session } => {
                if !self.availability.connected(session) {
                    return;
                }
                // A new connection means a new session. Every reference from
                // the old session is dropped before the fresh snapshot lands.
                self.generation = self.coordinator.reconnect();
                self.status = ConnectionStatus::Connecting;
                self.monitor_refresh_in_flight = false;
                self.monitor_refresh_needed = false;
                cx.notify();
            }
            SessionUpdate::Snapshot { session, snapshot } => {
                if !self.availability.snapshot_received(session) {
                    return;
                }
                apply_snapshot(self.coordinator.state_mut(), &snapshot);
                self.output_router.replace_monitors(&snapshot.monitors);
                self.status = ConnectionStatus::Connected;
                self.sync_bar_output(cx);
                cx.notify();
            }
            SessionUpdate::Event { session, event } => {
                if !self.availability.is_runtime_session(session) {
                    return;
                }

                let monitor_change = match &event {
                    crate::services::hyprland::Event::FocusedMonitor { monitor, .. } => {
                        self.output_router.set_focused(monitor);
                        Some(false)
                    }
                    crate::services::hyprland::Event::MonitorAdded { name } => {
                        self.output_router.add_monitor(name);
                        Some(true)
                    }
                    crate::services::hyprland::Event::MonitorRemoved { name } => {
                        self.output_router.remove_monitor(name);
                        Some(true)
                    }
                    crate::services::hyprland::Event::ConfigReloaded => Some(true),
                    _ => None,
                };

                apply_event(self.coordinator.state_mut(), &event);
                if let Some(needs_refresh) = monitor_change {
                    if needs_refresh {
                        self.request_monitor_refresh();
                    }
                    self.sync_bar_output(cx);
                }
                cx.notify();
            }
            SessionUpdate::Disconnected {
                session,
                reason,
                retrying,
            } => {
                if !self.availability.disconnected(session) {
                    return;
                }
                // Keep the last visible snapshot, but mark it stale and stop
                // accepting commands until a new snapshot arrives.
                self.status = ConnectionStatus::Unavailable { reason, retrying };
                self.coordinator
                    .fail_pending("the compositor connection ended");
                self.monitor_refresh_in_flight = false;
                self.monitor_refresh_needed = false;
                cx.notify();
            }
            SessionUpdate::CommandFinished {
                session,
                action,
                result,
            } => {
                if self.availability.command_session() != Some(session) {
                    return;
                }
                let generation = self.generation;
                let outcome = match result {
                    Ok(()) => ActionResult::Completed { action, generation },
                    Err(message) => ActionResult::Failed {
                        action,
                        generation,
                        message,
                    },
                };
                self.coordinator.apply_result(outcome);
                cx.notify();
            }
            SessionUpdate::MonitorSnapshot { session, monitors } => {
                if !self.availability.is_runtime_session(session) {
                    return;
                }
                self.monitor_refresh_in_flight = false;
                if self.availability.is_live(session) {
                    match monitors {
                        Ok(monitors) => {
                            apply_monitors(self.coordinator.state_mut(), &monitors);
                            self.output_router.replace_monitors(&monitors);
                            self.sync_bar_output(cx);
                        }
                        Err(error) => {
                            eprintln!("rshell: failed to refresh compositor monitors: {error}");
                        }
                    }
                }
                if self.monitor_refresh_needed {
                    self.request_monitor_refresh();
                }
                cx.notify();
            }
        }
    }

    /// Ask the runtime for current compositor monitor geometry.
    ///
    /// One refresh runs at a time. A later event marks another refresh as
    /// needed, so neither event order loses the newest geometry.
    fn request_monitor_refresh(&mut self) {
        self.monitor_refresh_needed = true;
        if self.monitor_refresh_in_flight {
            return;
        }
        let Some(runtime_session) = self.availability.command_session() else {
            self.monitor_refresh_needed = false;
            return;
        };

        self.monitor_refresh_needed = false;
        self.monitor_refresh_in_flight = true;
        if let Err(error) = self.session.refresh_monitors(runtime_session) {
            self.monitor_refresh_in_flight = false;
            eprintln!("rshell: failed to queue a compositor monitor refresh: {error}");
        }
    }

    /// The window options for the current bar target.
    fn bar_window_options(&self, cx: &App) -> Option<(WindowOptions, DisplayId)> {
        let target = self.bar_target.as_ref()?;
        let displays = cx.displays();
        let display = displays
            .iter()
            .find(|display| display.id() == target.display_id)?
            .clone();
        let bounds = display.bounds();
        // A layer surface is measured in logical pixels. The compositor scales
        // it to the output, so the surface must ask for the logical width.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                bounds.origin,
                size(px(target.logical_width), px(top_bar::BAR_HEIGHT)),
            ))),
            focus: false,
            show: true,
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: BAR_NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Top,
                anchor: layer_shell::Anchor::TOP
                    | layer_shell::Anchor::LEFT
                    | layer_shell::Anchor::RIGHT,
                exclusive_zone: Some(px(top_bar::BAR_HEIGHT)),
                exclusive_edge: Some(layer_shell::Anchor::TOP),
                margin: Some((px(0.), px(0.), px(0.), px(0.))),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
            }),
            display_id: Some(target.display_id),
            // The compositor blurs what is behind the surface. The bar draws
            // its Meniscus tint on top of that blur. Power saving and the
            // solid fallbacks ask for no blur.
            window_background: materials::glass_window_background(&self.tokens),
            app_id: Some("rshell".to_owned()),
            ..Default::default()
        };
        Some((options, target.display_id))
    }

    /// Close the bar surface.
    fn close_bar_surface(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.bar_window.take()
            && let Err(error) = window.update(cx, |_, window, _| window.remove_window())
        {
            eprintln!("rshell: failed to close the bar surface: {error:#}");
        }
    }

    /// Select the output that should carry the bar.
    fn select_bar_target(&self, displays: &[Rc<dyn PlatformDisplay>]) -> Option<BarTarget> {
        let available: BTreeSet<_> = self
            .output_router
            .outputs()
            .filter(|route| display_for_output(displays, route.name()).is_some())
            .map(|route| route.name().to_owned())
            .collect();

        if let Some(route) = self
            .output_router
            .select(self.preferred_output.as_deref(), &available)
            && let Some(display) = display_for_output(displays, route.name())
        {
            let width = route
                .logical_width()
                .unwrap_or_else(|| f32::from(display.bounds().size.width));
            return Some(BarTarget {
                monitor_name: Some(route.name().to_owned()),
                display_id: display.id(),
                logical_width: width,
            });
        }

        // Before the first compositor snapshot, use a deterministic display.
        // A later snapshot replaces this fallback with a named output.
        let display = displays
            .iter()
            .min_by_key(|display| u64::from(display.id()))?
            .clone();
        Some(BarTarget {
            monitor_name: None,
            display_id: display.id(),
            logical_width: f32::from(display.bounds().size.width),
        })
    }

    /// Move the bar to the selected output when that output changes.
    fn sync_bar_output(&mut self, cx: &mut Context<Self>) {
        let displays = cx.displays();
        if displays.is_empty() {
            self.close_bar_surface(cx);
            self.bar_target = None;
            return;
        }

        let Some(target) = self.select_bar_target(&displays) else {
            self.close_bar_surface(cx);
            self.bar_target = None;
            return;
        };

        let same_display = self
            .bar_target
            .as_ref()
            .is_some_and(|current| current.display_id == target.display_id);
        if same_display {
            let old_width = self
                .bar_target
                .as_ref()
                .map(|current| current.logical_width);
            self.bar_target = Some(target.clone());

            if old_width != Some(target.logical_width)
                && let Some(window) = self.bar_window.as_ref()
            {
                // The fallback surface opens before the first snapshot, so its
                // width can differ from the compositor's logical width at
                // fractional scale. Resize the existing surface in place.
                let resized = window
                    .update(cx, |_, window, _| {
                        window.resize(size(px(target.logical_width), px(top_bar::BAR_HEIGHT)));
                    })
                    .is_ok();
                if resized {
                    return;
                }
                self.close_bar_surface(cx);
            }

            if self.bar_window.is_some() || self.bar_open_pending {
                return;
            }
            self.schedule_bar_open(cx);
            return;
        }

        // A different display needs a new layer surface. Close the old one
        // first so two bars can never reserve space on two outputs.
        self.close_bar_surface(cx);
        self.bar_target = Some(target);
        self.schedule_bar_open(cx);
    }

    /// Schedule one deferred bar open.
    fn schedule_bar_open(&mut self, cx: &mut Context<Self>) {
        if self.bar_open_pending {
            return;
        }
        self.bar_open_pending = true;
        let entity = cx.entity();
        cx.defer(move |cx| open_bar_surface(&entity, cx));
    }

    /// React to an output change.
    fn handle_display_event(&mut self, event: DisplayEvent, cx: &mut Context<Self>) {
        match event {
            DisplayEvent::Removed(display_id) => {
                if self
                    .bar_target
                    .as_ref()
                    .is_some_and(|target| target.display_id == display_id)
                {
                    self.close_bar_surface(cx);
                    self.bar_target = None;
                }
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
            }
            DisplayEvent::Added(_) => {
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
            }
            DisplayEvent::Changed { changes, .. } if changes.contains(DisplayChanges::BOUNDS) => {
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
            }
            _ => {}
        }
    }
}

impl Render for ShellApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        top_bar::render(self, cx)
    }
}

/// Find the display that matches a Hyprland monitor name.
///
/// GPUI derives the display UUID from the Wayland output name, so the same
/// name resolves to the same display on both sides.
fn display_for_output(
    displays: &[Rc<dyn PlatformDisplay>],
    name: &str,
) -> Option<Rc<dyn PlatformDisplay>> {
    let uuid = Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes());
    displays
        .iter()
        .find(|display| display.uuid().ok() == Some(uuid))
        .cloned()
}

/// Open the bar surface.
///
/// The window renders the application entity as its root. The open therefore
/// runs at the app level, outside an update of that entity.
fn open_bar_surface(entity: &Entity<ShellApp>, cx: &mut App) {
    let should_open = entity.update(cx, |shell, _| {
        shell.bar_open_pending = false;
        shell.bar_window.is_none() && shell.bar_target.is_some()
    });
    if !should_open {
        return;
    }

    let Some((options, display_id)) = entity.read(cx).bar_window_options(cx) else {
        eprintln!("rshell: the compositor reported no outputs; the bar stays closed");
        return;
    };
    let monitor_name = entity
        .read(cx)
        .bar_target
        .as_ref()
        .and_then(|target| target.monitor_name.clone());

    match cx.open_window(options, move |_window, _cx| entity.clone()) {
        Ok(handle) => {
            let handle = AnyWindowHandle::from(handle);
            entity.update(cx, |shell, _cx| {
                shell.bar_window = Some(handle);
            });
            eprintln!(
                "rshell: bar opened on display_id={display_id:?} monitor={monitor_name:?} namespace={BAR_NAMESPACE} exclusive_zone={}",
                top_bar::BAR_HEIGHT
            );
        }
        Err(error) => {
            eprintln!("rshell: failed to open the bar surface: {error:#}");
        }
    }
}

/// Open the real bar. This is the normal launch path.
pub fn open_shell(cx: &mut App) {
    // The bar surface opens when the compositor reports its outputs. The
    // entity owns that decision, because the snapshot carries the output
    // scale that the layer surface needs.
    let _entity = cx.new(ShellApp::new);
}

/// Open the ordinary window. This is the smoke path.
pub fn open_smoke_window(cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(960.), px(120.)), cx)),
        titlebar: Some(gpui_kit::TitlebarOptions {
            title: Some("rshell".into()),
            ..Default::default()
        }),
        app_id: Some("rshell-smoke".to_owned()),
        ..Default::default()
    };

    if let Err(error) = gpui_kit::open_window(options, cx, |_, cx| cx.new(ShellApp::new)) {
        eprintln!("failed to open rshell window: {error:#}");
        std::process::exit(1);
    }
}
