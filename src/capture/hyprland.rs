use std::{
    collections::HashMap,
    fs::File,
    os::fd::AsFd,
    os::unix::fs::FileExt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{MemfdFlags, memfd_create},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::ObjectId,
    delegate_noop, event_created_child,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool},
};
use wayland_protocols::ext::{
    foreign_toplevel_list::v1::client::{
        ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1,
    },
    image_capture_source::v1::client::{
        ext_foreign_toplevel_image_capture_source_manager_v1, ext_image_capture_source_v1,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1, ext_image_copy_capture_manager_v1,
        ext_image_copy_capture_session_v1,
    },
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1,
};

use super::{CaptureOptions, CapturePixelFormat, CaptureRoute, CaptureStatus, CapturedFrame};
use crate::services::display_socket::{self, DisplaySocket};
use crate::{Error, Result};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const CONSTRAINT_TIMEOUT: Duration = Duration::from_secs(5);
const EVENT_POLL_INTERVAL: Duration = Duration::from_millis(50);
const MAX_CAPTURE_BUFFER_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXT_CAPTURE_FAILURES: u32 = 3;
const CAPTURE_TEST_APP_ID: &str = "rshell.capture-test";

type ExtToplevelManager = ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1;
type ExtToplevelHandle = ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
type ExtSourceManager =
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
type ExtSource = ext_image_capture_source_v1::ExtImageCaptureSourceV1;
type ExtCopyManager = ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1;
type ExtSession = ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1;
type ExtFrame = ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1;
type ScreencopyManager = zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;
type ScreencopyFrame = zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1;

/// Sends frames through a bounded queue and counts frames dropped by the UI.
pub(crate) struct BoundedFrameSender {
    sender: SyncSender<CapturedFrame>,
    dropped: u64,
}

impl BoundedFrameSender {
    pub(crate) fn new(sender: SyncSender<CapturedFrame>) -> Self {
        Self { sender, dropped: 0 }
    }

    pub(crate) fn send(&mut self, mut frame: CapturedFrame) -> Result<()> {
        frame.dropped_frames = self.dropped;
        match self.sender.try_send(frame) {
            Ok(()) => {
                self.dropped = 0;
                Ok(())
            }
            Err(TrySendError::Full(_)) => {
                self.dropped += 1;
                Ok(())
            }
            Err(TrySendError::Disconnected(_)) => {
                Err("the capture UI stopped receiving frames".into())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProtocolCapabilities {
    pub(crate) shm: bool,
    pub(crate) image_copy: bool,
    pub(crate) image_source: bool,
    pub(crate) toplevel_list: bool,
    pub(crate) screencopy: bool,
    pub(crate) output: bool,
}

impl ProtocolCapabilities {
    pub(crate) fn select_route(self) -> Result<CaptureRoute> {
        if self.shm && self.image_copy && self.image_source && self.toplevel_list {
            return Ok(CaptureRoute::ImageCopy);
        }

        if self.shm && self.screencopy && self.output {
            return Ok(CaptureRoute::ScreencopyOutput);
        }

        Err(format!(
            "compositor does not expose a supported capture route (wl_shm={}, ext_image_copy_capture={}, ext_toplevel_source={}, ext_toplevel_list={}, zwlr_screencopy={}, wl_output={})",
            self.shm,
            self.image_copy,
            self.image_source,
            self.toplevel_list,
            self.screencopy,
            self.output
        )
        .into())
    }
}

use super::toplevel_mapping::{
    hyprland_toplevel_mapping_manager_v1::HyprlandToplevelMappingManagerV1 as MappingManager,
    hyprland_toplevel_window_mapping_handle_v1::{
        self, HyprlandToplevelWindowMappingHandleV1 as MappingHandle,
    },
};

struct Toplevel {
    address: Option<u64>,
    handle: ExtToplevelHandle,
    app_id: Option<String>,
    title: Option<String>,
    identifier: Option<String>,
    closed: bool,
}

#[derive(Default)]
struct BufferConstraints {
    width: Option<u32>,
    height: Option<u32>,
    formats: Vec<wl_shm::Format>,
    generation: u64,
    done: bool,
}

impl BufferConstraints {
    fn begin_batch(&mut self) {
        if self.done {
            self.formats.clear();
            self.done = false;
        }
    }

    fn complete_batch(&mut self) -> u64 {
        self.done = true;
        self.generation = self.generation.saturating_add(1);
        self.generation
    }
}

struct ExtFrameState {
    frame: ExtFrame,
    constraint_generation: u64,
}

struct CaptureBuffer {
    file: File,
    buffer: wl_buffer::WlBuffer,
    width: u32,
    height: u32,
    stride: u32,
    format: wl_shm::Format,
}

impl Drop for CaptureBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

#[derive(Default)]
struct ScreencopyBufferInfo {
    format: Option<wl_shm::Format>,
    width: Option<u32>,
    height: Option<u32>,
    stride: Option<u32>,
    y_invert: bool,
}

struct CaptureState {
    shm: Option<wl_shm::WlShm>,
    toplevel_manager: Option<ExtToplevelManager>,
    mapping_manager: Option<MappingManager>,
    source_manager: Option<ExtSourceManager>,
    copy_manager: Option<ExtCopyManager>,
    screencopy_manager: Option<ScreencopyManager>,
    output: Option<wl_output::WlOutput>,
    output_name: Option<String>,
    capabilities: ProtocolCapabilities,
    route: Option<CaptureRoute>,
    target_app_id: Option<String>,
    target_address: Option<u64>,
    toplevels: HashMap<ObjectId, Toplevel>,
    target: Option<ObjectId>,
    source: Option<ExtSource>,
    session: Option<ExtSession>,
    ext_frame: Option<ExtFrameState>,
    ext_constraints: BufferConstraints,
    ext_required_generation: Option<u64>,
    ext_wait_started: Option<Instant>,
    ext_consecutive_failures: u32,
    capture_buffer: Option<CaptureBuffer>,
    screencopy_frame: Option<ScreencopyFrame>,
    screencopy_buffer_info: ScreencopyBufferInfo,
    frames: BoundedFrameSender,
    statuses: Sender<CaptureStatus>,
    visible: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    started: Instant,
    sent_frame: bool,
    source_closed: bool,
    fatal_error: Option<Error>,
}

impl CaptureState {
    fn new(
        frames: BoundedFrameSender,
        statuses: Sender<CaptureStatus>,
        visible: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        options: CaptureOptions,
    ) -> Self {
        Self {
            shm: None,
            toplevel_manager: None,
            mapping_manager: None,
            source_manager: None,
            copy_manager: None,
            screencopy_manager: None,
            output: None,
            output_name: None,
            capabilities: ProtocolCapabilities {
                shm: false,
                image_copy: false,
                image_source: false,
                toplevel_list: false,
                screencopy: false,
                output: false,
            },
            route: None,
            target_app_id: options.target_app_id,
            target_address: options.target_address,
            toplevels: HashMap::new(),
            target: None,
            source: None,
            session: None,
            ext_frame: None,
            ext_constraints: BufferConstraints::default(),
            ext_required_generation: None,
            ext_wait_started: None,
            ext_consecutive_failures: 0,
            capture_buffer: None,
            screencopy_frame: None,
            screencopy_buffer_info: ScreencopyBufferInfo::default(),
            frames,
            statuses,
            visible,
            stop,
            started: Instant::now(),
            sent_frame: false,
            source_closed: false,
            fatal_error: None,
        }
    }

    fn send_status(&self, status: CaptureStatus) {
        let _ = self.statuses.send(status);
    }

    fn set_fatal_error(&mut self, error: impl Into<Error>) {
        if self.fatal_error.is_none() {
            self.fatal_error = Some(error.into());
        }
    }

    fn destroy_ext_frame(&mut self) {
        if let Some(active) = self.ext_frame.take() {
            active.frame.destroy();
        }
    }

    fn clear_constraint_wait(&mut self) {
        self.ext_required_generation = None;
        self.ext_wait_started = None;
    }

    fn require_new_constraints(&mut self, used_generation: u64) {
        if self.ext_constraints.generation > used_generation {
            self.clear_constraint_wait();
            return;
        }

        self.ext_required_generation = Some(used_generation.saturating_add(1));
        self.ext_wait_started = Some(Instant::now());
    }

    fn constraint_wait_timed_out(&self) -> bool {
        self.ext_wait_started
            .is_some_and(|started| started.elapsed() >= CONSTRAINT_TIMEOUT)
    }

    fn constraint_wait_error(&self) -> Error {
        format!(
            "the compositor did not provide new capture constraints after a buffer-constraints failure within {CONSTRAINT_TIMEOUT:?}"
        )
        .into()
    }

    fn select_target(&self, toplevel: &Toplevel) -> bool {
        if let Some(address) = self.target_address {
            return toplevel.address == Some(address);
        }
        // `app_id` is only a fallback filter because two windows of the same
        // app share an app ID. The window address above is exact.
        match self.target_app_id.as_deref() {
            Some(target) => toplevel.app_id.as_deref() == Some(target),
            None => toplevel
                .app_id
                .as_deref()
                .is_some_and(|app_id| app_id != CAPTURE_TEST_APP_ID),
        }
    }

    fn try_select_target(&mut self, qh: &QueueHandle<Self>) -> Result<()> {
        if self.target.is_some() || self.source.is_some() {
            return Ok(());
        }

        let target = self
            .toplevels
            .iter()
            .find(|(_, toplevel)| !toplevel.closed && self.select_target(toplevel))
            .map(|(id, _)| id.clone());
        let Some(target) = target else {
            return Ok(());
        };

        let toplevel = self
            .toplevels
            .get(&target)
            .ok_or_else(|| "the selected toplevel disappeared".to_owned())?;
        let handle = toplevel.handle.clone();
        let app_id = toplevel.app_id.clone();
        let title = toplevel.title.clone();
        let identifier = toplevel.identifier.clone();

        let source_manager = self
            .source_manager
            .as_ref()
            .ok_or_else(|| "the toplevel image source manager is unavailable".to_owned())?;
        let copy_manager = self
            .copy_manager
            .as_ref()
            .ok_or_else(|| "the image copy capture manager is unavailable".to_owned())?;

        let source = source_manager.create_source(&handle, qh, ());
        let session = copy_manager.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            qh,
            (),
        );

        self.target = Some(target);
        self.source = Some(source);
        self.session = Some(session);
        self.send_status(CaptureStatus::TargetSelected {
            app_id,
            title,
            identifier,
        });
        Ok(())
    }

    fn ensure_ext_buffer(&mut self, qh: &QueueHandle<Self>) -> Result<()> {
        let Some(width) = self.ext_constraints.width else {
            return Ok(());
        };
        let Some(height) = self.ext_constraints.height else {
            return Ok(());
        };
        let Some(format) = select_shm_format(&self.ext_constraints.formats) else {
            return Err(
                "the compositor did not advertise an ARGB8888 or XRGB8888 shared-memory format"
                    .into(),
            );
        };

        let stride = width
            .checked_mul(4)
            .ok_or_else(|| "capture width overflowed".to_owned())?;
        let needs_new_buffer = self.capture_buffer.as_ref().is_none_or(|buffer| {
            buffer.width != width
                || buffer.height != height
                || buffer.stride != stride
                || buffer.format != format
        });
        if !needs_new_buffer {
            return Ok(());
        }

        self.capture_buffer = None;
        let shm = self
            .shm
            .as_ref()
            .ok_or_else(|| "wl_shm is unavailable".to_owned())?;
        self.capture_buffer = Some(create_buffer(shm, qh, width, height, stride, format)?);
        Ok(())
    }

    fn create_ext_frame(&mut self, qh: &QueueHandle<Self>) -> Result<()> {
        let constraint_generation = self.ext_constraints.generation;
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| "the image copy capture session is unavailable".to_owned())?;
        let buffer = self
            .capture_buffer
            .as_ref()
            .ok_or_else(|| "the image copy capture buffer is unavailable".to_owned())?;
        let frame = session.create_frame(qh, ());
        frame.attach_buffer(&buffer.buffer);
        frame.damage_buffer(0, 0, buffer.width as i32, buffer.height as i32);
        frame.capture();
        self.ext_frame = Some(ExtFrameState {
            frame,
            constraint_generation,
        });
        Ok(())
    }

    fn create_screencopy_frame(&mut self, qh: &QueueHandle<Self>) -> Result<()> {
        let manager = self
            .screencopy_manager
            .as_ref()
            .ok_or_else(|| "the screencopy manager is unavailable".to_owned())?;
        let output = self
            .output
            .as_ref()
            .ok_or_else(|| "the wl_output capture source is unavailable".to_owned())?;
        let frame = manager.capture_output(0, output, qh, ());
        self.screencopy_frame = Some(frame);
        self.screencopy_buffer_info = ScreencopyBufferInfo::default();
        Ok(())
    }

    fn manage_capture(&mut self, qh: &QueueHandle<Self>) -> Result<()> {
        if let Some(required_generation) = self.ext_required_generation
            && self.ext_constraints.generation < required_generation
            && self.constraint_wait_timed_out()
        {
            return Err(self.constraint_wait_error());
        }

        if !self.visible.load(Ordering::Acquire) {
            self.destroy_ext_frame();
            if let Some(frame) = self.screencopy_frame.take() {
                frame.destroy();
            }
            return Ok(());
        }

        match self.route {
            Some(CaptureRoute::ImageCopy) => {
                if let Some(required_generation) = self.ext_required_generation {
                    if self.ext_constraints.generation < required_generation {
                        if self.constraint_wait_timed_out() {
                            return Err(self.constraint_wait_error());
                        }
                        return Ok(());
                    }
                    self.clear_constraint_wait();
                }

                if self.ext_frame.is_none() && self.session.is_some() && self.ext_constraints.done {
                    self.ensure_ext_buffer(qh)?;
                    if self.capture_buffer.is_some() {
                        self.create_ext_frame(qh)?;
                    }
                }
            }
            Some(CaptureRoute::ScreencopyOutput) if self.screencopy_frame.is_none() => {
                self.create_screencopy_frame(qh)?;
            }
            Some(CaptureRoute::ScreencopyOutput) => {}
            None => {}
        }
        Ok(())
    }

    fn matching_capture_buffer(
        &self,
        width: u32,
        height: u32,
        stride: u32,
        format: wl_shm::Format,
    ) -> Option<wl_buffer::WlBuffer> {
        self.capture_buffer
            .as_ref()
            .filter(|buffer| {
                buffer.width == width
                    && buffer.height == height
                    && buffer.stride == stride
                    && buffer.format == format
            })
            .map(|buffer| buffer.buffer.clone())
    }

    fn send_buffer(&mut self, y_invert: bool) -> Result<()> {
        let Some(buffer) = self.capture_buffer.as_ref() else {
            return Err("the capture buffer is unavailable".into());
        };
        let bytes = read_buffer(buffer, y_invert)?;
        let frame = CapturedFrame {
            width: buffer.width,
            height: buffer.height,
            stride: buffer.stride,
            format: match buffer.format {
                wl_shm::Format::Argb8888 => CapturePixelFormat::Argb8888,
                wl_shm::Format::Xrgb8888 => CapturePixelFormat::Xrgb8888,
                format => {
                    return Err(format!("unsupported shared-memory format {format:?}").into());
                }
            },
            bytes,
            dropped_frames: 0,
        };
        self.frames.send(frame)?;
        self.sent_frame = true;
        Ok(())
    }

    fn release_capture(&mut self) {
        self.destroy_ext_frame();
        if let Some(frame) = self.screencopy_frame.take() {
            frame.destroy();
        }
        if let Some(session) = self.session.take() {
            session.destroy();
        }
        if let Some(source) = self.source.take() {
            source.destroy();
        }
        self.capture_buffer = None;
        self.ext_constraints = BufferConstraints::default();
        self.clear_constraint_wait();
        self.ext_consecutive_failures = 0;
    }

    fn fail_capture(&mut self, error: impl Into<Error>) {
        self.set_fatal_error(error);
        self.release_capture();
    }

    fn startup_timed_out(&self) -> bool {
        !self.sent_frame && self.started.elapsed() >= STARTUP_TIMEOUT
    }

    fn startup_timeout_error(&self) -> Error {
        if self.target.is_none() {
            if self.target_address.is_some() {
                return "No Wayland toplevel mapped to the selected window".into();
            }
            if let Some(app_id) = &self.target_app_id {
                return format!(
                    "no mapped toplevel matched app ID {app_id:?} within {STARTUP_TIMEOUT:?}"
                )
                .into();
            }
        }
        format!("the compositor did not produce a capture frame within {STARTUP_TIMEOUT:?}").into()
    }
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
pub(crate) fn run(
    options: CaptureOptions,
    display: Option<&DisplaySocket>,
    frames: SyncSender<CapturedFrame>,
    statuses: Sender<CaptureStatus>,
    visible: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    let _ = statuses.send(CaptureStatus::Starting);
    let connection = display_socket::connect_to(display)
        .map_err(|error| format!("failed to connect to the Wayland compositor: {error}"))?;
    let (globals, mut queue) = registry_queue_init::<CaptureState>(&connection)
        .map_err(|error| format!("failed to initialize the Wayland registry: {error}"))?;
    let queue_handle = queue.handle();
    let mut state = CaptureState::new(
        BoundedFrameSender::new(frames),
        statuses.clone(),
        visible,
        stop,
        options,
    );

    bind_globals(&globals, &queue_handle, &mut state)?;
    let route = match state.capabilities.select_route() {
        Ok(route) => route,
        Err(reason) => {
            let _ = statuses.send(CaptureStatus::Unavailable {
                reason: reason.into(),
            });
            return Ok(());
        }
    };
    if state.target_address.is_some()
        && (state.mapping_manager.is_none() || route != CaptureRoute::ImageCopy)
    {
        state.send_status(CaptureStatus::Unavailable {
            reason: Error::custom("The compositor does not provide mapped per-window capture")
                .into(),
        });
        return Ok(());
    }
    state.route = Some(route);
    let label = match route {
        CaptureRoute::ImageCopy => "per-window toplevel".to_owned(),
        CaptureRoute::ScreencopyOutput => self_output_label(&state),
    };
    state.send_status(CaptureStatus::RouteSelected { route, label });

    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("Wayland registry roundtrip failed: {error}"))?;
    state.try_select_target(&queue_handle)?;

    event_loop(&mut state, &mut queue)?;
    Ok(())
}

fn bind_globals(
    globals: &GlobalList,
    queue_handle: &QueueHandle<CaptureState>,
    state: &mut CaptureState,
) -> Result<()> {
    if state.target_address.is_some() {
        state.mapping_manager = globals
            .bind::<MappingManager, CaptureState, _>(queue_handle, 1..=1, ())
            .ok();
    }

    if let Ok(shm) = globals.bind::<wl_shm::WlShm, CaptureState, _>(queue_handle, 1..=1, ()) {
        state.shm = Some(shm);
        state.capabilities.shm = true;
    }

    if let Ok(manager) =
        globals.bind::<ExtToplevelManager, CaptureState, _>(queue_handle, 1..=1, ())
    {
        state.toplevel_manager = Some(manager);
        state.capabilities.toplevel_list = true;
    }

    if let Ok(manager) = globals.bind::<ExtSourceManager, CaptureState, _>(queue_handle, 1..=1, ())
    {
        state.source_manager = Some(manager);
        state.capabilities.image_source = true;
    }

    if let Ok(manager) = globals.bind::<ExtCopyManager, CaptureState, _>(queue_handle, 1..=1, ()) {
        state.copy_manager = Some(manager);
        state.capabilities.image_copy = true;
    }

    if let Ok(manager) = globals.bind::<ScreencopyManager, CaptureState, _>(queue_handle, 1..=3, ())
    {
        state.screencopy_manager = Some(manager);
        state.capabilities.screencopy = true;
    }

    if let Ok(output) =
        globals.bind::<wl_output::WlOutput, CaptureState, _>(queue_handle, 1..=4, ())
    {
        state.output = Some(output);
        state.capabilities.output = true;
    }

    Ok(())
}

fn is_disconnect(revents: PollFlags) -> bool {
    revents.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL)
}

fn terminal_state(state: &mut CaptureState) -> Result<bool> {
    if let Some(error) = state.fatal_error.take() {
        return Err(error);
    }
    Ok(state.source_closed)
}

fn event_loop(state: &mut CaptureState, queue: &mut EventQueue<CaptureState>) -> Result<()> {
    let result = event_loop_inner(state, queue);
    state.release_capture();
    let _ = queue.flush();
    result
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn event_loop_inner(state: &mut CaptureState, queue: &mut EventQueue<CaptureState>) -> Result<()> {
    loop {
        if state.stop.load(Ordering::Acquire) {
            return Ok(());
        }

        queue
            .flush()
            .map_err(|error| format!("failed to flush Wayland requests: {error}"))?;
        queue
            .dispatch_pending(state)
            .map_err(|error| format!("failed to dispatch Wayland events: {error}"))?;
        if terminal_state(state)? {
            return Ok(());
        }

        state.try_select_target(&queue.handle())?;
        state.manage_capture(&queue.handle())?;
        if state.startup_timed_out() {
            let reason = state.startup_timeout_error().into();
            let _ = state.statuses.send(CaptureStatus::Unavailable { reason });
            return Ok(());
        }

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
        if is_disconnect(revents) {
            return Err("the Wayland connection closed".into());
        }
        if revents.contains(PollFlags::IN) {
            read_guard
                .read()
                .map_err(|error| format!("failed to read Wayland events: {error}"))?;
            queue
                .dispatch_pending(state)
                .map_err(|error| format!("failed to dispatch Wayland events: {error}"))?;
            if terminal_state(state)? {
                return Ok(());
            }
        }
    }
}

fn self_output_label(state: &CaptureState) -> String {
    state
        .output_name
        .clone()
        .unwrap_or_else(|| "compositor output".to_owned())
}

fn is_supported_capture_format(format: wl_shm::Format) -> bool {
    matches!(format, wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888)
}

fn select_shm_format(formats: &[wl_shm::Format]) -> Option<wl_shm::Format> {
    formats
        .iter()
        .copied()
        .find(|format| *format == wl_shm::Format::Argb8888)
        .or_else(|| {
            formats
                .iter()
                .copied()
                .find(|format| *format == wl_shm::Format::Xrgb8888)
        })
}

fn create_buffer(
    shm: &wl_shm::WlShm,
    queue_handle: &QueueHandle<CaptureState>,
    width: u32,
    height: u32,
    stride: u32,
    format: wl_shm::Format,
) -> Result<CaptureBuffer> {
    let size = usize::try_from(stride)
        .ok()
        .and_then(|stride| {
            usize::try_from(height)
                .ok()
                .and_then(|height| stride.checked_mul(height))
        })
        .ok_or_else(|| "capture buffer size overflowed".to_owned())?;
    if size > MAX_CAPTURE_BUFFER_BYTES {
        return Err(format!(
            "capture buffer requires {size} bytes, above the {MAX_CAPTURE_BUFFER_BYTES}-byte limit"
        )
        .into());
    }
    let size_i32 = i32::try_from(size)
        .map_err(|_| "capture buffer size does not fit the Wayland protocol".to_owned())?;

    let fd = memfd_create("rshell-capture", MemfdFlags::CLOEXEC)
        .map_err(|error| format!("failed to create the capture memory buffer: {error}"))?;
    let file = File::from(fd);
    file.set_len(size as u64)
        .map_err(|error| format!("failed to size the capture memory buffer: {error}"))?;

    let pool = shm.create_pool(file.as_fd(), size_i32, queue_handle, ());
    let buffer = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride as i32,
        format,
        queue_handle,
        (),
    );
    pool.destroy();

    Ok(CaptureBuffer {
        file,
        buffer,
        width,
        height,
        stride,
        format,
    })
}

fn reverse_rows(bytes: &mut [u8], stride: usize, height: usize) {
    for row in 0..height / 2 {
        let top = row * stride;
        let bottom = (height - row - 1) * stride;
        for index in 0..stride {
            bytes.swap(top + index, bottom + index);
        }
    }
}

fn read_buffer(buffer: &CaptureBuffer, y_invert: bool) -> Result<Vec<u8>> {
    let width = usize::try_from(buffer.width).map_err(|_| "buffer width overflowed".to_owned())?;
    let height =
        usize::try_from(buffer.height).map_err(|_| "buffer height overflowed".to_owned())?;
    let stride =
        usize::try_from(buffer.stride).map_err(|_| "buffer stride overflowed".to_owned())?;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "buffer row size overflowed".to_owned())?;
    if stride < row_bytes {
        return Err(format!(
            "buffer stride {stride} is smaller than the required row size {row_bytes}"
        )
        .into());
    }
    let size = stride
        .checked_mul(height)
        .ok_or_else(|| "buffer size overflowed".to_owned())?;
    let mut bytes = vec![0; size];

    for row in 0..height {
        let mut offset = row * stride;
        let destination_end = (row + 1) * stride;
        let mut destination = row * stride;
        while destination < destination_end {
            let read = buffer
                .file
                .read_at(&mut bytes[destination..destination_end], offset as u64)
                .map_err(|error| format!("failed to read the captured frame: {error}"))?;
            if read == 0 {
                return Err("the captured frame ended before the full row was available".into());
            }
            destination += read;
            offset += read;
        }
    }

    if y_invert {
        reverse_rows(&mut bytes, stride, height);
    }

    Ok(bytes)
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for CaptureState {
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

impl Dispatch<ExtToplevelManager, ()> for CaptureState {
    event_created_child!(CaptureState, ExtToplevelManager, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtToplevelHandle, ())
    ]);

    fn event(
        state: &mut Self,
        _manager: &ExtToplevelManager,
        event: ext_foreign_toplevel_list_v1::Event,
        _data: &(),
        _connection: &Connection,
        queue_handle: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
                if let Some(manager) = &state.mapping_manager {
                    manager.get_window_for_toplevel(&toplevel, queue_handle, toplevel.id());
                }
                state.toplevels.insert(
                    toplevel.id(),
                    Toplevel {
                        address: None,
                        handle: toplevel,
                        app_id: None,
                        title: None,
                        identifier: None,
                        closed: false,
                    },
                );
            }
            ext_foreign_toplevel_list_v1::Event::Finished => {}
            _ => {}
        }
    }
}

impl Dispatch<ExtToplevelHandle, ()> for CaptureState {
    fn event(
        state: &mut Self,
        handle: &ExtToplevelHandle,
        event: ext_foreign_toplevel_handle_v1::Event,
        _data: &(),
        _connection: &Connection,
        _queue_handle: &QueueHandle<Self>,
    ) {
        let Some(toplevel) = state.toplevels.get_mut(&handle.id()) else {
            return;
        };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                toplevel.title = Some(title.to_owned());
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                toplevel.app_id = Some(app_id.to_owned());
            }
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                toplevel.identifier = Some(identifier.to_owned());
            }
            ext_foreign_toplevel_handle_v1::Event::Done => {
                let _ = state.statuses.send(CaptureStatus::ToplevelDiscovered);
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                toplevel.closed = true;
                if state.target == Some(handle.id()) {
                    state.source_closed = true;
                    state.send_status(CaptureStatus::SourceClosed);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<MappingHandle, ObjectId> for CaptureState {
    fn event(
        state: &mut Self,
        handle: &MappingHandle,
        event: hyprland_toplevel_window_mapping_handle_v1::Event,
        toplevel_id: &ObjectId,
        _connection: &Connection,
        _queue_handle: &QueueHandle<Self>,
    ) {
        if let hyprland_toplevel_window_mapping_handle_v1::Event::WindowAddress {
            address_hi,
            address,
        } = event
            && let Some(toplevel) = state.toplevels.get_mut(toplevel_id)
        {
            toplevel.address = Some((u64::from(address_hi) << 32) | u64::from(address));
        }
        handle.destroy();
    }
}

delegate_noop!(CaptureState: ignore MappingManager);

impl Dispatch<ExtSession, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _session: &ExtSession,
        event: ext_image_copy_capture_session_v1::Event,
        _data: &(),
        _connection: &Connection,
        queue_handle: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.ext_constraints.begin_batch();
                state.ext_constraints.width = Some(width);
                state.ext_constraints.height = Some(height);
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                state.ext_constraints.begin_batch();
                if let Ok(format) = format.into_result() {
                    state.ext_constraints.formats.push(format);
                }
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                let generation = state.ext_constraints.complete_batch();
                if state
                    .ext_frame
                    .as_ref()
                    .is_some_and(|active| active.constraint_generation < generation)
                {
                    state.destroy_ext_frame();
                }
                if state
                    .ext_required_generation
                    .is_some_and(|required_generation| required_generation <= generation)
                {
                    state.clear_constraint_wait();
                }
                if let Err(error) = state.ensure_ext_buffer(queue_handle) {
                    state.set_fatal_error(error);
                }
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                state.source_closed = true;
                state.send_status(CaptureStatus::SourceClosed);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtFrame, ()> for CaptureState {
    fn event(
        state: &mut Self,
        frame: &ExtFrame,
        event: ext_image_copy_capture_frame_v1::Event,
        _data: &(),
        _connection: &Connection,
        _queue_handle: &QueueHandle<Self>,
    ) {
        if !state
            .ext_frame
            .as_ref()
            .is_some_and(|active| active.frame.id() == frame.id())
        {
            return;
        }

        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => {
                if let Some(active) = state.ext_frame.take() {
                    active.frame.destroy();
                }
                state.ext_consecutive_failures = 0;
                state.clear_constraint_wait();
                if state.visible.load(Ordering::Acquire)
                    && let Err(error) = state.send_buffer(false)
                {
                    state.set_fatal_error(error);
                }
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                let reason_debug = format!("{reason:?}");
                let used_generation = state.ext_frame.take().map(|active| {
                    active.frame.destroy();
                    active.constraint_generation
                });
                if let Some(used_generation) = used_generation {
                    match reason.into_result() {
                        Ok(ext_image_copy_capture_frame_v1::FailureReason::Stopped) => {
                            state.source_closed = true;
                            state.send_status(CaptureStatus::SourceClosed);
                        }
                        Ok(ext_image_copy_capture_frame_v1::FailureReason::BufferConstraints) => {
                            state.send_status(CaptureStatus::Warning(format!(
                                "the compositor rejected the capture frame: {reason_debug}"
                            )));
                            state.require_new_constraints(used_generation);
                        }
                        Ok(ext_image_copy_capture_frame_v1::FailureReason::Unknown) | Err(_) => {
                            state.ext_consecutive_failures =
                                state.ext_consecutive_failures.saturating_add(1);
                            if state.ext_consecutive_failures >= MAX_EXT_CAPTURE_FAILURES {
                                state.fail_capture(format!(
                                    "the compositor rejected the capture frame after {MAX_EXT_CAPTURE_FAILURES} consecutive attempts: {reason_debug}"
                                ));
                            } else {
                                state.send_status(CaptureStatus::Warning(format!(
                                    "the compositor rejected the capture frame: {reason_debug}"
                                )));
                            }
                        }
                        Ok(_) => {}
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ScreencopyFrame, ()> for CaptureState {
    fn event(
        state: &mut Self,
        frame: &ScreencopyFrame,
        event: zwlr_screencopy_frame_v1::Event,
        _data: &(),
        _connection: &Connection,
        queue_handle: &QueueHandle<Self>,
    ) {
        if !state
            .screencopy_frame
            .as_ref()
            .is_some_and(|active| active.id() == frame.id())
        {
            return;
        }

        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                state.screencopy_buffer_info.format = format.into_result().ok();
                state.screencopy_buffer_info.width = Some(width);
                state.screencopy_buffer_info.height = Some(height);
                state.screencopy_buffer_info.stride = Some(stride);
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                let info = &state.screencopy_buffer_info;
                let (format, width, height, stride) = match (
                    info.format,
                    info.width,
                    info.height,
                    info.stride,
                ) {
                    (Some(format), Some(width), Some(height), Some(stride)) => {
                        (format, width, height, stride)
                    }
                    _ => {
                        state.fail_capture(
                            "the compositor did not provide a complete shared-memory screencopy buffer"
                                .to_owned(),
                        );
                        return;
                    }
                };
                if !is_supported_capture_format(format) {
                    state.fail_capture(format!(
                        "the compositor offered unsupported screencopy format {format:?}"
                    ));
                    return;
                }
                let Some(shm) = state.shm.as_ref() else {
                    state.fail_capture("wl_shm is unavailable".to_owned());
                    return;
                };
                let copy_buffer = if let Some(buffer) =
                    state.matching_capture_buffer(width, height, stride, format)
                {
                    buffer
                } else {
                    let new_buffer =
                        match create_buffer(shm, queue_handle, width, height, stride, format) {
                            Ok(buffer) => buffer,
                            Err(error) => {
                                state.fail_capture(error);
                                return;
                            }
                        };
                    let copy_buffer = new_buffer.buffer.clone();
                    state.capture_buffer = Some(new_buffer);
                    copy_buffer
                };
                frame.copy(&copy_buffer);
            }
            zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                state.screencopy_buffer_info.y_invert = flags
                    .into_result()
                    .map(|flags| flags.contains(zwlr_screencopy_frame_v1::Flags::YInvert))
                    .unwrap_or(false);
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                if let Some(active_frame) = state.screencopy_frame.take() {
                    active_frame.destroy();
                }
                if state.visible.load(Ordering::Acquire)
                    && let Err(error) = state.send_buffer(state.screencopy_buffer_info.y_invert)
                {
                    state.set_fatal_error(error);
                }
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                state.fail_capture("the compositor rejected the screencopy frame".to_owned());
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _output: &wl_output::WlOutput,
        event: wl_output::Event,
        _data: &(),
        _connection: &Connection,
        _queue_handle: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            state.output_name = Some(name.to_owned());
        }
    }
}

delegate_noop!(CaptureState: ignore wl_shm::WlShm);
delegate_noop!(CaptureState: ignore wl_shm_pool::WlShmPool);
delegate_noop!(CaptureState: ignore wl_buffer::WlBuffer);
delegate_noop!(CaptureState: ignore ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(CaptureState: ignore ext_image_capture_source_v1::ExtImageCaptureSourceV1);
delegate_noop!(CaptureState: ignore ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1);
delegate_noop!(CaptureState: ignore zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1);

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_capture_hyprland_select_route_prefers_image_copy_when_every_protocol_is_present()
    -> Result<()> {
        // -- Setup & Fixtures
        let capabilities = ProtocolCapabilities {
            shm: true,
            image_copy: true,
            image_source: true,
            toplevel_list: true,
            screencopy: true,
            output: true,
        };

        // -- Exec
        let route = capabilities.select_route()?;

        // -- Check
        assert_eq!(route, CaptureRoute::ImageCopy);

        Ok(())
    }

    #[test]
    fn test_capture_hyprland_select_route_screencopy_is_only_a_fallback() -> Result<()> {
        // -- Setup & Fixtures
        let capabilities = ProtocolCapabilities {
            shm: true,
            image_copy: false,
            image_source: false,
            toplevel_list: false,
            screencopy: true,
            output: true,
        };

        // -- Exec
        let route = capabilities.select_route()?;

        // -- Check
        assert_eq!(route, CaptureRoute::ScreencopyOutput);

        Ok(())
    }

    #[test]
    fn test_capture_hyprland_is_disconnect_lone_hup_is_a_disconnect() -> Result<()> {
        // -- Exec & Check
        assert!(is_disconnect(PollFlags::HUP));
        assert!(is_disconnect(PollFlags::ERR));
        assert!(is_disconnect(PollFlags::NVAL));
        assert!(!is_disconnect(PollFlags::IN));

        Ok(())
    }

    #[test]
    fn test_capture_hyprland_reverse_rows_reverses_complete_buffer_rows() -> Result<()> {
        // -- Setup & Fixtures
        let mut bytes = vec![1, 2, 3, 4, 5, 6, 7, 8];

        // -- Exec
        reverse_rows(&mut bytes, 4, 2);

        // -- Check
        assert_eq!(bytes, vec![5, 6, 7, 8, 1, 2, 3, 4]);

        Ok(())
    }

    #[test]
    fn test_capture_hyprland_select_route_missing_protocols_produce_explicit_error() -> Result<()> {
        // -- Setup & Fixtures
        let capabilities = ProtocolCapabilities {
            shm: true,
            image_copy: false,
            image_source: false,
            toplevel_list: false,
            screencopy: false,
            output: false,
        };

        // -- Exec
        let error = capabilities
            .select_route()
            .err()
            .ok_or("Should not select a capture route")?;

        // -- Check
        assert!(
            error
                .to_string()
                .contains("does not expose a supported capture route")
        );

        Ok(())
    }
}

// endregion: --- Tests
