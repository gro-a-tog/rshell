//! Wayland clipboard selection worker.

use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1,
};

use super::display_socket::{self, DisplaySocket};
use crate::Result;

/// Maximum time that the worker waits for one clipboard transfer.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(2);

/// Maximum size accepted from the compositor.
const MAX_TRANSFER_BYTES: usize = crate::services::clipboard_history::MAX_CLIPBOARD_ENTRY_BYTES;

/// Maximum number of pending worker results.
const RESULT_QUEUE_CAPACITY: usize = 16;

/// Time between Wayland socket polls.
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(50);

const TEXT_MIME_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

type ExtManager = ext_data_control_manager_v1::ExtDataControlManagerV1;
type ExtDevice = ext_data_control_device_v1::ExtDataControlDeviceV1;
type ExtOffer = ext_data_control_offer_v1::ExtDataControlOfferV1;

/// Command sent to the clipboard worker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClipboardWorkerCommand {
    /// Discard entries that the worker published before this command.
    Clear,
}

/// Result published by the clipboard worker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClipboardWorkerResult {
    /// The compositor selection protocol is available.
    Ready,

    /// The compositor published new clipboard text.
    Text(String),

    /// One transfer failed, but the worker remains available.
    TransferFailed(crate::Failure),

    /// The worker acknowledged a history clear.
    Cleared,

    /// The compositor does not expose a supported clipboard selection path.
    Unavailable(crate::Failure),
}

/// Clipboard selection worker.
///
/// The worker owns a separate Wayland connection to the shell's display. The
/// shell receives only bounded text and status results through a channel.
pub struct ClipboardWorker {
    pub cmd_tx: SyncSender<ClipboardWorkerCommand>,
    pub result_rx: Receiver<ClipboardWorkerResult>,
    stop: Arc<AtomicBool>,
    _thread: Option<std::thread::JoinHandle<()>>,
}

impl ClipboardWorker {
    /// Spawn the worker on its own thread, where it connects to `display`,
    /// the shell's display. Without one the worker reports that the
    /// clipboard is unavailable. Fails when the OS refuses the worker thread.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    pub fn spawn(display: Option<DisplaySocket>) -> crate::Result<Self> {
        let (result_tx, result_rx) = mpsc::sync_channel(RESULT_QUEUE_CAPACITY);
        let (cmd_tx, cmd_rx) = mpsc::sync_channel(RESULT_QUEUE_CAPACITY);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name(crate::services::thread_name::CLIPBOARD.into())
            .spawn(move || {
                if let Err(error) = run(display.as_ref(), &result_tx, &worker_stop, &cmd_rx) {
                    let _ = result_tx.send(ClipboardWorkerResult::Unavailable(error.into()));
                }
            })?;
        Ok(Self {
            cmd_tx,
            result_rx,
            stop,
            _thread: Some(thread),
        })
    }
}

impl Drop for ClipboardWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

struct OfferState {
    offer: ExtOffer,
    mime_types: Vec<String>,
}

struct ClipboardState {
    manager: Option<ExtManager>,
    device: Option<ExtDevice>,
    offers: HashMap<ObjectId, OfferState>,
    pending_selection: Option<ObjectId>,
    current_selection: Option<ObjectId>,
    results: SyncSender<ClipboardWorkerResult>,
    stop: Arc<AtomicBool>,
    finished: bool,
}

impl ClipboardState {
    fn new(results: SyncSender<ClipboardWorkerResult>, stop: Arc<AtomicBool>) -> Self {
        Self {
            manager: None,
            device: None,
            offers: HashMap::new(),
            pending_selection: None,
            current_selection: None,
            results,
            stop,
            finished: false,
        }
    }

    fn destroy_offer(&mut self, id: ObjectId) {
        if let Some(offer) = self.offers.remove(&id) {
            offer.offer.destroy();
        }
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn publish_pending_selection(&mut self, connection: &Connection) {
        let Some(id) = self.pending_selection.take() else {
            return;
        };
        let Some(offer) = self.offers.remove(&id) else {
            return;
        };
        let Some(mime_type) = select_text_mime(&offer.mime_types) else {
            offer.offer.destroy();
            return;
        };
        let result = receive_text(&offer.offer, mime_type, connection);
        offer.offer.destroy();
        match result {
            Ok(text) => {
                let _ = self.results.send(ClipboardWorkerResult::Text(text));
            }
            Err(error) => {
                let _ = self
                    .results
                    .send(ClipboardWorkerResult::TransferFailed(error.into()));
            }
        }
    }
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn run(
    display: Option<&DisplaySocket>,
    results: &SyncSender<ClipboardWorkerResult>,
    stop: &Arc<AtomicBool>,
    cmd_rx: &Receiver<ClipboardWorkerCommand>,
) -> Result<()> {
    let connection = display_socket::connect_to(display)
        .map_err(|error| format!("failed to connect to the Wayland compositor: {error}"))?;
    let (globals, mut queue) = registry_queue_init::<ClipboardState>(&connection)
        .map_err(|error| format!("failed to initialize the Wayland registry: {error}"))?;
    let queue_handle = queue.handle();
    let mut state = ClipboardState::new(results.clone(), stop.clone());

    let seat = globals
        .bind::<wl_seat::WlSeat, ClipboardState, _>(&queue_handle, 1..=1, ())
        .map_err(|error| format!("failed to bind the Wayland seat: {error}"))?;
    let manager = globals
        .bind::<ExtManager, ClipboardState, _>(&queue_handle, 1..=1, ())
        .map_err(|_| {
            "the compositor does not expose ext-data-control-v1 for clipboard history".to_owned()
        })?;
    let device = manager.get_data_device(&seat, &queue_handle, ());
    state.manager = Some(manager);
    state.device = Some(device);

    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("Wayland clipboard roundtrip failed: {error}"))?;
    let _ = results.send(ClipboardWorkerResult::Ready);
    state.publish_pending_selection(&connection);

    event_loop(&mut state, &mut queue, &connection, cmd_rx)
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn event_loop(
    state: &mut ClipboardState,
    queue: &mut EventQueue<ClipboardState>,
    connection: &Connection,
    cmd_rx: &Receiver<ClipboardWorkerCommand>,
) -> Result<()> {
    loop {
        if state.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if state.finished {
            return Err("the compositor ended the clipboard data-control session".into());
        }

        queue
            .flush()
            .map_err(|error| format!("failed to flush Wayland clipboard requests: {error}"))?;
        queue
            .dispatch_pending(state)
            .map_err(|error| format!("failed to dispatch Wayland clipboard events: {error}"))?;
        state.publish_pending_selection(connection);
        handle_commands(state, cmd_rx);

        let Some(read_guard) = queue.prepare_read() else {
            continue;
        };
        let connection_fd = read_guard.connection_fd();
        let mut poll_fds = [PollFd::new(
            &connection_fd,
            PollFlags::IN | PollFlags::ERR | PollFlags::HUP,
        )];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: EVENT_POLL_INTERVAL.subsec_nanos() as i64,
        };
        match poll(&mut poll_fds, Some(&timeout)) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(format!("Wayland socket polling failed: {error}").into()),
        }

        let revents = poll_fds[0].revents();
        if revents.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) {
            return Err("the Wayland connection closed".into());
        }
        if revents.contains(PollFlags::IN) {
            read_guard
                .read()
                .map_err(|error| format!("failed to read Wayland clipboard events: {error}"))?;
            queue
                .dispatch_pending(state)
                .map_err(|error| format!("failed to dispatch Wayland clipboard events: {error}"))?;
            state.publish_pending_selection(connection);
            handle_commands(state, cmd_rx);
        }
    }
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn handle_commands(state: &mut ClipboardState, cmd_rx: &Receiver<ClipboardWorkerCommand>) {
    while let Ok(command) = cmd_rx.try_recv() {
        match command {
            ClipboardWorkerCommand::Clear => {
                if state.results.send(ClipboardWorkerResult::Cleared).is_err() {
                    break;
                }
            }
        }
    }
}

fn select_text_mime(mime_types: &[String]) -> Option<&str> {
    TEXT_MIME_TYPES
        .iter()
        .copied()
        .find(|preferred| mime_types.iter().any(|mime| mime == preferred))
}

fn receive_text(offer: &ExtOffer, mime_type: &str, connection: &Connection) -> Result<String> {
    let (read, write) = rustix::pipe::pipe()
        .map_err(|error| format!("failed to create the clipboard pipe: {error}"))?;
    offer.receive(mime_type.to_owned(), write.as_fd());
    drop(write);
    connection
        .flush()
        .map_err(|error| format!("failed to request clipboard data: {error}"))?;

    let bytes = read_pipe(read)?;
    String::from_utf8(bytes)
        .map_err(|error| format!("clipboard data was not valid UTF-8: {error}").into())
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn read_pipe(read: rustix::fd::OwnedFd) -> Result<Vec<u8>> {
    let mut file = File::from(read);
    let flags = fcntl_getfl(&file)
        .map_err(|error| format!("failed to read clipboard pipe flags: {error}"))?;
    fcntl_setfl(&file, flags | OFlags::NONBLOCK)
        .map_err(|error| format!("failed to make the clipboard pipe nonblocking: {error}"))?;

    let deadline = Instant::now() + TRANSFER_TIMEOUT;
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                if bytes.len().saturating_add(count) > MAX_TRANSFER_BYTES {
                    return Err(format!(
                        "clipboard entry exceeds the {MAX_TRANSFER_BYTES}-byte limit"
                    )
                    .into());
                }
                bytes.extend_from_slice(&chunk[..count]);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err("clipboard transfer timed out".into());
                }
                let timeout = Timespec {
                    tv_sec: remaining.as_secs() as i64,
                    tv_nsec: remaining.subsec_nanos() as i64,
                };
                let mut poll_fds = [PollFd::new(&file, PollFlags::IN | PollFlags::HUP)];
                match poll(&mut poll_fds, Some(&timeout)) {
                    Ok(_) => {}
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(error) => {
                        return Err(format!("clipboard pipe polling failed: {error}").into());
                    }
                }
            }
            Err(error) => return Err(format!("failed to read clipboard data: {error}").into()),
        }
    }
    Ok(bytes)
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ClipboardState {
    fn event(
        _state: &mut Self,
        _registry: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _connection: &Connection,
        _queue_handle: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDevice, ()> for ClipboardState {
    fn event(
        state: &mut Self,
        _device: &ExtDevice,
        event: ext_data_control_device_v1::Event,
        _data: &(),
        _connection: &Connection,
        _queue_handle: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                state.offers.insert(
                    id.id(),
                    OfferState {
                        offer: id,
                        mime_types: Vec::new(),
                    },
                );
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                let new_selection = id.as_ref().map(|offer| offer.id());
                if let Some(previous) = state.current_selection.clone()
                    && new_selection.as_ref() != Some(&previous)
                {
                    state.destroy_offer(previous);
                }
                state.current_selection = new_selection.clone();
                state.pending_selection = new_selection;
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(id) } => {
                state.destroy_offer(id.id());
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: None } => {}
            ext_data_control_device_v1::Event::Finished => {
                state.finished = true;
            }
            _ => {}
        }
    }

    event_created_child!(ClipboardState, ExtDevice, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtOffer, ()),
    ]);
}

impl Dispatch<ExtOffer, ()> for ClipboardState {
    fn event(
        state: &mut Self,
        offer: &ExtOffer,
        event: ext_data_control_offer_v1::Event,
        _data: &(),
        _connection: &Connection,
        _queue_handle: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some(offer) = state.offers.get_mut(&offer.id())
        {
            offer.mime_types.push(mime_type.to_owned());
        }
    }
}

delegate_noop!(ClipboardState: ignore wl_seat::WlSeat);
delegate_noop!(ClipboardState: ignore ExtManager);

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::display_socket::Decoy;

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_clipboard_worker_spawn_connects_to_the_display_it_is_handed() -> Result<()> {
        // -- Setup & Fixtures
        let decoy = Decoy::new("clipboard")?;

        // -- Exec
        let worker = ClipboardWorker::spawn(Some(decoy.socket.clone()))?;
        // The decoy closes the connection, so the worker cannot go on.
        let connected = decoy.connected_within(Duration::from_secs(5));
        let result = worker.result_rx.recv_timeout(Duration::from_secs(5))?;

        // -- Check
        assert!(connected, "Should connect to the display it was handed");
        assert!(
            matches!(result, ClipboardWorkerResult::Unavailable(_)),
            "{result:?}"
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_clipboard_worker_spawn_without_a_display_is_unavailable() -> Result<()> {
        // -- Exec
        // A shell built for a test has no display to hand over.
        let worker = ClipboardWorker::spawn(None)?;
        let result = worker.result_rx.recv_timeout(Duration::from_secs(5))?;

        // -- Check
        let ClipboardWorkerResult::Unavailable(reason) = result else {
            return Err(format!("Should be unavailable: {result:?}").into());
        };
        assert_eq!(
            reason.to_string(),
            "failed to connect to the Wayland compositor: Could not find wayland compositor"
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_clipboard_worker_handle_commands_clear_is_acknowledged() -> Result<()> {
        // -- Setup & Fixtures
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        let (cmd_tx, cmd_rx) = mpsc::sync_channel(1);
        cmd_tx.send(ClipboardWorkerCommand::Clear)?;
        let mut state = ClipboardState::new(result_tx, Arc::new(AtomicBool::new(false)));

        // -- Exec
        handle_commands(&mut state, &cmd_rx);

        // -- Check
        assert_eq!(result_rx.recv()?, ClipboardWorkerResult::Cleared);

        Ok(())
    }

    #[test]
    fn test_services_clipboard_worker_select_text_mime_prefers_utf8_text() -> Result<()> {
        // -- Setup & Fixtures
        let mime_types = vec![
            "text/plain".to_owned(),
            "UTF8_STRING".to_owned(),
            "text/plain;charset=utf-8".to_owned(),
        ];

        // -- Exec & Check
        assert_eq!(
            select_text_mime(&mime_types),
            Some("text/plain;charset=utf-8")
        );

        Ok(())
    }

    #[test]
    fn test_services_clipboard_worker_select_text_mime_non_text_is_not_read() -> Result<()> {
        // -- Setup & Fixtures
        let mime_types = vec!["image/png".to_owned()];

        // -- Exec & Check
        assert_eq!(select_text_mime(&mime_types), None);

        Ok(())
    }
}

// endregion: --- Tests
