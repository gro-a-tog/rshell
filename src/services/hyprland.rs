//! Hyprland IPC: request-socket queries, event-stream parsing, and commands.
//!
//! Hyprland exposes two unix sockets per compositor instance:
//!
//! - `.socket.sock` answers one request per connection. JSON queries use the
//!   `j/` prefix. The compositor closes the connection after the reply.
//! - `.socket2.sock` is a long-lived event stream. It replays nothing, so the
//!   shell must subscribe first and then take a snapshot over the request
//!   socket.
//!
//! Event payloads are text, not JSON. Fields are separated by commas and the
//! last field (usually a window title) may itself contain commas. Parsing here
//! is pure so the protocol rules are testable without a compositor.

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

use derive_more::{Display, From};
use log::{debug, warn};
use serde::{Deserialize, de::DeserializeOwned};

/// Maximum bytes read from one request-socket reply.
const MAX_REPLY_BYTES: u64 = 4 * 1024 * 1024;

/// Read and write timeout for one request-socket round trip.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

/// One compositor instance's socket paths.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SocketPaths {
    command: PathBuf,
    events: PathBuf,
}

impl SocketPaths {
    /// Resolve the sockets of the instance named by the environment.
    pub fn from_env() -> Option<Self> {
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")?;
        let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
        if signature.is_empty() {
            return None;
        }
        Some(Self::new(Path::new(&runtime_dir), &signature))
    }

    pub fn new(runtime_dir: &Path, signature: &str) -> Self {
        let base = runtime_dir.join("hypr").join(signature);
        Self {
            command: base.join(".socket.sock"),
            events: base.join(".socket2.sock"),
        }
    }

    pub fn command(&self) -> &Path {
        &self.command
    }

    pub fn events(&self) -> &Path {
        &self.events
    }
}

/// A failure while speaking the Hyprland IPC protocol.
#[derive(Debug, Display, From)]
pub enum IpcError {
    #[display("hyprland ipc protocol error: {_0}")]
    Protocol(String),

    // -- Externals
    #[display("hyprland ipc io error: {_0}")]
    #[from]
    Io(io::Error),
    #[display("hyprland ipc json error: {_0}")]
    #[from]
    Json(serde_json::Error),
}

impl std::error::Error for IpcError {}

/// Send one request to the command socket and return the raw reply.
pub fn request(paths: &SocketPaths, request: &str) -> Result<String, IpcError> {
    let mut stream = UnixStream::connect(paths.command())?;
    stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    stream.shutdown(std::net::Shutdown::Write)?;

    let mut reply = Vec::new();
    stream.take(MAX_REPLY_BYTES).read_to_end(&mut reply)?;
    Ok(String::from_utf8_lossy(&reply).into_owned())
}

fn query_json<T: DeserializeOwned>(paths: &SocketPaths, command: &str) -> Result<T, IpcError> {
    let reply = request(paths, &format!("j/{command}"))?;
    Ok(serde_json::from_str(&reply)?)
}

/// One monitor as reported by `j/monitors`.
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    pub focused: bool,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    pub scale: f64,
}

/// One workspace as reported by `j/workspaces`.
#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    pub id: i64,
    pub name: String,
}

/// One window as reported by `j/clients`.
#[derive(Clone, Debug, PartialEq)]
pub struct Client {
    pub address: String,
    pub title: String,
    pub class: String,
    pub workspace: Option<i64>,
    pub monitor: Option<i64>,
}

/// A complete compositor snapshot taken over the request socket.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub monitors: Vec<Monitor>,
    pub workspaces: Vec<Workspace>,
    pub clients: Vec<Client>,
    pub active_workspace: Option<i64>,
    pub focused_window: Option<String>,
    pub keyboard_layout: Option<KeyboardLayout>,
}

#[derive(Deserialize)]
struct RawKeyboardDevice {
    name: String,

    #[serde(default)]
    main: bool,

    #[serde(default, rename = "activeKeymap", alias = "active_keymap")]
    active_keymap: Option<String>,
    layout: Option<String>,
}

/// Result of querying the main keyboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardLayout {
    pub name: String,
    pub layout: String,
    pub configured_layouts: Option<usize>,
}

/// Query the main keyboard layout from `j/devices`.
pub fn fetch_keyboard_layout(paths: &SocketPaths) -> Result<Option<KeyboardLayout>, IpcError> {
    let raw: serde_json::Value = query_json(paths, "devices")?;
    if let Some(keyboards) = raw.get("keyboards").and_then(|v| v.as_array()) {
        for kb in keyboards {
            if let Ok(dev) = serde_json::from_value::<RawKeyboardDevice>(kb.clone())
                && dev.main
                && let Some(layout) = dev.active_keymap
            {
                return Ok(Some(KeyboardLayout {
                    name: dev.name,
                    layout,
                    configured_layouts: dev.layout.map(|layouts| {
                        layouts
                            .split(',')
                            .filter(|layout| !layout.trim().is_empty())
                            .count()
                    }),
                }));
            }
        }
    }
    Ok(None)
}

/// A window rectangle in workspace coordinates, normalized to the output.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceRectangle {
    pub address: String,
    pub workspace: u64,
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub title: String,
}

pub fn fetch_workspace_rectangles(
    paths: &SocketPaths,
) -> Result<Vec<WorkspaceRectangle>, IpcError> {
    let monitors = fetch_monitors(paths)?;
    let clients: Vec<RawClient> = query_json(paths, "clients")?;
    Ok(clients
        .into_iter()
        .filter_map(|client| {
            let workspace = u64::try_from(client.workspace?.id)
                .ok()
                .filter(|id| *id > 0)?;
            let monitor = monitors
                .iter()
                .find(|monitor| Some(monitor.id) == client.monitor)?;
            if monitor.width <= 0
                || monitor.height <= 0
                || !monitor.scale.is_finite()
                || monitor.scale <= 0.0
            {
                return None;
            }
            let x = normalize_axis(
                client.at[0],
                client.size[0],
                monitor.x,
                monitor.width,
                monitor.scale,
            )?;
            let y = normalize_axis(
                client.at[1],
                client.size[1],
                monitor.y,
                monitor.height,
                monitor.scale,
            )?;
            Some(WorkspaceRectangle {
                address: valid_address(&client.address)?,
                workspace,
                position: [x.0, y.0],
                size: [x.1, y.1],
                title: client.title.chars().take(48).collect(),
            })
        })
        .collect())
}

fn normalize_axis(
    start: i64,
    length: i64,
    origin: i64,
    pixels: i64,
    scale: f64,
) -> Option<(f32, f32)> {
    let extent = pixels as f64 / scale;
    let local = start as f64 - origin as f64;
    let min = (local / extent).clamp(0., 1.);
    let max = ((local + length as f64) / extent).clamp(0., 1.);
    (max > min).then_some((min as f32, (max - min) as f32))
}

/// Query the current monitor geometry and focus state.
pub fn fetch_monitors(paths: &SocketPaths) -> Result<Vec<Monitor>, IpcError> {
    let raw_monitors: Vec<RawMonitor> = query_json(paths, "monitors")?;
    Ok(raw_monitors
        .into_iter()
        .filter_map(Monitor::from_raw)
        .collect())
}

impl Snapshot {
    /// Query every part of the snapshot. Order matters only for readability;
    /// each query is independent.
    pub fn fetch(paths: &SocketPaths) -> Result<Self, IpcError> {
        let raw_monitors: Vec<RawMonitor> = query_json(paths, "monitors")?;
        let raw_workspaces: Vec<RawWorkspace> = query_json(paths, "workspaces")?;
        let raw_clients: Vec<RawClient> = query_json(paths, "clients")?;
        let raw_active: RawWorkspace = query_json(paths, "activeworkspace")?;
        let raw_focused: RawClient = query_json(paths, "activewindow")?;

        Ok(Self {
            monitors: raw_monitors
                .into_iter()
                .filter_map(Monitor::from_raw)
                .collect(),
            workspaces: raw_workspaces
                .into_iter()
                .filter_map(Workspace::from_raw)
                .collect(),
            clients: raw_clients
                .into_iter()
                .filter_map(Client::from_raw)
                .collect(),
            active_workspace: valid_workspace_id(raw_active.id),
            focused_window: valid_address(&raw_focused.address),
            keyboard_layout: fetch_keyboard_layout(paths).ok().flatten(),
        })
    }
}

impl Monitor {
    fn from_raw(raw: RawMonitor) -> Option<Self> {
        if raw.name.is_empty() {
            return None;
        }
        Some(Self {
            id: raw.id,
            name: raw.name,
            focused: raw.focused,
            x: raw.x,
            y: raw.y,
            width: raw.width,
            height: raw.height,
            scale: raw.scale,
        })
    }
}

impl Workspace {
    fn from_raw(raw: RawWorkspace) -> Option<Self> {
        if raw.name.is_empty() {
            return None;
        }
        Some(Self {
            id: raw.id,
            name: raw.name,
        })
    }
}

impl Client {
    fn from_raw(raw: RawClient) -> Option<Self> {
        let address = valid_address(&raw.address)?;
        Some(Self {
            address,
            title: raw.title,
            class: raw.class,
            workspace: raw.workspace.and_then(|w| valid_workspace_id(w.id)),
            monitor: raw.monitor,
        })
    }
}

/// A workspace id that the shell can address. Special workspaces are negative.
fn valid_workspace_id(id: i64) -> Option<i64> {
    (id > 0).then_some(id)
}

fn parse_drag_position(value: &str) -> Option<[f32; 2]> {
    let (x, y) = value.split_once(',')?;
    let point = [x.parse::<f32>().ok()?, y.parse::<f32>().ok()?];
    point.iter().all(|value| value.is_finite()).then_some(point)
}

pub fn cursor_position(paths: &SocketPaths) -> Result<[f32; 2], IpcError> {
    #[derive(Deserialize)]
    struct Cursor {
        x: f32,
        y: f32,
    }
    let Cursor { x, y } = query_json(paths, "cursorpos")?;
    Ok([x, y])
}

/// Whether the compositor carries the rshell drag-preview patch.
///
/// Stock Hyprland answers the probe with an unknown-request message, so
/// `Ok(false)` means the shell resizes the window instead.
pub fn supports_native_drag_preview(paths: &SocketPaths) -> crate::Result<bool> {
    let reply = request(paths, "rshell-drag-preview-version")?;
    Ok(native_drag_preview_supported(&reply))
}

/// Whether a reply to `rshell-drag-preview-version` names the one patch
/// version this shell speaks.
fn native_drag_preview_supported(reply: &str) -> bool {
    reply.trim() == "1"
}

/// A compositor-side scale of the dragged window, drawn by the rshell
/// drag-preview patch. The command worker owns this so leaving the drag area,
/// dropping, or stopping the worker resets the scale.
pub struct NativeDragPreview {
    paths: SocketPaths,
    address: String,
    elasticity: u8,
    immediate: bool,
}

impl NativeDragPreview {
    pub fn start(
        paths: &SocketPaths,
        address: &str,
        elasticity: u8,
        immediate: bool,
    ) -> crate::Result<Self> {
        let address = valid_address(address)
            .ok_or_else(|| IpcError::Protocol("invalid drag window address".to_owned()))?;
        let preview = Self {
            paths: paths.clone(),
            address,
            elasticity,
            immediate,
        };
        preview.dispatch_scale(0.30)?;
        Ok(preview)
    }

    fn dispatch_scale(&self, scale: f32) -> crate::Result<()> {
        dispatch_window_command(
            &self.paths,
            &drag_preview_request(&self.address, scale, self.elasticity, self.immediate),
        )?;
        Ok(())
    }
}

impl Drop for NativeDragPreview {
    fn drop(&mut self) {
        // The compositor resets the preview itself when the native drag ends,
        // and then rejects this reset because the window is no longer the drag
        // target. Only a reset during the drag has to succeed.
        if let Err(error) = self.dispatch_scale(1.) {
            debug!("native drag preview reset was not applied: {error}");
        }
    }
}

/// The request text that sets the drag preview's scale.
///
/// `elasticity` is a percentage. The patch takes it as a fraction from 0 to 1,
/// and `immediate` as 0 or 1.
fn drag_preview_request(address: &str, scale: f32, elasticity: u8, immediate: bool) -> String {
    let elasticity = f32::from(elasticity.min(100)) / 100.;
    let immediate = u8::from(immediate);
    format!("rshell-drag-preview {address} {scale} {elasticity} {immediate}")
}

/// A temporary resize of a floating window. The command worker owns this so
/// leaving the drag area, dropping, or stopping the worker restores the size.
pub struct DragResize {
    paths: SocketPaths,
    address: String,
    original: [i64; 2],
    target: [i64; 2],
    minimum: [i64; 2],
    grab_offset: [f64; 2],
    current: [i64; 2],
}

impl DragResize {
    pub fn start(
        paths: &SocketPaths,
        address: &str,
        pointer: [f32; 2],
    ) -> Result<Option<Self>, IpcError> {
        let address = valid_address(address)
            .ok_or_else(|| IpcError::Protocol("invalid drag window address".to_owned()))?;
        let clients: Vec<RawClient> = query_json(paths, "clients")?;
        let Some(client) = clients
            .iter()
            .find(|window| window.address == address && window.floating)
        else {
            return Ok(None);
        };
        let [width, height] = client.size;
        if width <= 0 || height <= 0 {
            return Ok(None);
        }
        let minimum = drag_minimum_size(client.at, client.size, pointer);
        let scale = (220. / width as f64)
            .min(145. / height as f64)
            .max(minimum[0] as f64 / width as f64)
            .max(minimum[1] as f64 / height as f64);
        if scale >= 1. {
            return Ok(None);
        }
        Ok(Some(Self {
            paths: paths.clone(),
            address,
            original: client.size,
            target: [
                (width as f64 * scale).round().max(1.) as i64,
                (height as f64 * scale).round().max(1.) as i64,
            ],
            minimum,
            grab_offset: std::array::from_fn(|axis| {
                f64::from(pointer[axis]) - client.at[axis] as f64
            }),
            current: client.size,
        }))
    }

    pub fn set_progress(&mut self, progress: f32, pointer: [f32; 2]) -> Result<(), IpcError> {
        let size = std::array::from_fn(|axis| {
            let start = self.original[axis] as f64;
            let target = self.target[axis] as f64;
            // Scale the bounce to the preview size so large windows do not
            // collapse to a point when the spring passes its target.
            let progress = f64::from(progress);
            let size = if progress <= 1. {
                start + (target - start) * progress
            } else {
                target * (2. - progress)
            };
            (size.round() as i64).clamp(self.minimum[axis], self.original[axis])
        });
        if size != self.current {
            // The resize dispatcher can change the origin. Restore the
            // native drag's grab offset in the same compositor IPC batch.
            let [x, y] = std::array::from_fn(|axis| {
                (f64::from(pointer[axis]) - self.grab_offset[axis]).round() as i64
            });
            let [width, height] = size;
            // The batch can apply the resize and still fail. Record a shrink
            // first, so `Drop` restores the original size after a failure.
            if size != self.original {
                self.current = size;
            }
            let address = &self.address;
            let reply = request(
                &self.paths,
                &format!(
                    r#"[[BATCH]]dispatch hl.dsp.window.resize({{ x = {width}, y = {height}, window = "address:{address}" }});dispatch hl.dsp.window.move({{ x = {x}, y = {y}, window = "address:{address}" }})"#
                ),
            )?;
            if !batch_succeeded(&reply, 2) {
                return Err(IpcError::Protocol(reply.trim().to_owned()));
            }
            self.current = size;
        }
        Ok(())
    }

    fn apply(&self, [width, height]: [i64; 2]) -> Result<(), IpcError> {
        dispatch_window_command(
            &self.paths,
            &format!(
                "dispatch hl.dsp.window.resize({{ x = {width}, y = {height}, window = \"address:{}\" }})",
                self.address
            ),
        )
    }
}

impl Drop for DragResize {
    fn drop(&mut self) {
        if self.current == self.original {
            return;
        }
        // A native drag can put a temporarily floating tile back in its layout.
        if let Ok(clients) = query_json::<Vec<RawClient>>(&self.paths, "clients")
            && !clients
                .iter()
                .any(|window| window.address == self.address && window.floating)
        {
            return;
        }
        if let Err(error) = self.apply(self.original) {
            warn!("could not restore drag window size: {error}");
        }
    }
}

/// The smallest size that keeps the pointer inside the dragged window.
///
/// Hyprland's native drag keeps the initial offset from the top-left corner.
/// Keep some window content past that point even at the peak of the bounce.
fn drag_minimum_size(origin: [i64; 2], size: [i64; 2], pointer: [f32; 2]) -> [i64; 2] {
    const GRAB_MARGIN: f64 = 12.;
    std::array::from_fn(|axis| {
        let offset = f64::from(pointer[axis]) - origin[axis] as f64;
        ((offset.max(0.) + GRAB_MARGIN).ceil() as i64).clamp(1, size[axis])
    })
}

/// Whether a `[[BATCH]]` reply reports `ok` for each of its `commands`.
///
/// Hyprland joins the replies of a batch, with or without blank lines between
/// them, so `okok` and `ok\n\n\nok` both report two successes.
fn batch_succeeded(reply: &str, commands: usize) -> bool {
    let mut rest = reply.trim();
    for _ in 0..commands {
        let Some(tail) = rest.strip_prefix("ok") else {
            return false;
        };
        rest = tail.trim_start();
    }
    rest.is_empty()
}

pub fn move_window_to_workspace(
    paths: &SocketPaths,
    address: &str,
    workspace: u64,
    syntax: DispatchSyntax,
) -> Result<(), IpcError> {
    let address = valid_address(address)
        .ok_or_else(|| IpcError::Protocol("invalid drag window address".to_owned()))?;
    let clients: Vec<RawClient> = query_json(paths, "clients")?;
    if !clients.iter().any(|window| window.address == address) {
        return Err(IpcError::Protocol("the dragged window closed".to_owned()));
    }
    dispatch_window_move(paths, &address, &workspace.to_string(), syntax)
}

/// A compositor window address.
///
/// The JSON queries report the address with a `0x` prefix. The event stream
/// reports the same address without one. Both forms are normalized to the
/// prefixed form, so an address from an event and an address from a snapshot
/// name the same window.
fn valid_address(address: &str) -> Option<String> {
    let address = address.trim();
    let hex = address.strip_prefix("0x").unwrap_or(address);
    if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("0x{hex}"))
}

/// One event from `.socket2.sock`.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    WorkspaceActivated {
        id: Option<i64>,
        name: String,
    },
    WorkspaceCreated {
        id: Option<i64>,
        name: String,
    },
    WorkspaceDestroyed {
        id: Option<i64>,
        name: String,
    },
    WorkspaceRenamed {
        id: i64,
        name: String,
    },
    WorkspaceIdChanged {
        old_id: u32,
        new_id: u32,
    },
    WorkspaceMoved {
        id: i64,
        name: String,
        monitor: String,
    },
    ActiveWindow {
        address: Option<String>,
    },

    /// The legacy focused-window event. It carries the class and the title.
    ActiveWindowLegacy {
        class: String,
        title: String,
    },
    OpenWindow {
        address: String,
        workspace: String,
        class: String,
        title: String,
    },
    CloseWindow {
        address: String,
    },
    MoveWindow {
        address: String,
        workspace: Option<i64>,
        workspace_name: String,
    },
    WindowTitle {
        address: String,
        title: String,
    },
    FocusedMonitor {
        monitor: String,
        workspace: String,
    },
    MonitorAdded {
        name: String,
    },
    MonitorRemoved {
        name: String,
    },

    /// The compositor configuration changed. Monitor geometry may have changed.
    ConfigReloaded,
    WorkspaceDragStarted {
        address: Option<String>,
    },
    WorkspaceDragEnded {
        position: Option<[f32; 2]>,
    },
    FloatChanged {
        address: String,
        floating: bool,
    },
    ActiveLayout {
        keyboard: String,
        layout: String,
    },
}

/// Parse one event-stream line.
///
/// Returns `None` for unknown events and for malformed payloads. Malformed
/// payloads are never turned into default objects.
pub fn parse_event(line: &str) -> Option<Event> {
    let line = line.trim_end_matches(['\n', '\r']);
    let (name, payload) = line.split_once(">>")?;
    match name {
        "workspace" => Some(Event::WorkspaceActivated {
            id: payload.parse::<i64>().ok().filter(|id| *id > 0),
            name: payload.to_owned(),
        }),
        "workspacev2" => {
            let (id, name) = payload.split_once(',')?;
            let id = id.parse::<i64>().ok()?;
            Some(Event::WorkspaceActivated {
                id: (id > 0).then_some(id),
                name: name.to_owned(),
            })
        }
        "createworkspace" => Some(Event::WorkspaceCreated {
            id: payload.parse::<i64>().ok().filter(|id| *id > 0),
            name: payload.to_owned(),
        }),
        "createworkspacev2" => {
            let (id, name) = payload.split_once(',')?;
            let id = id.parse::<i64>().ok()?;
            Some(Event::WorkspaceCreated {
                id: (id > 0).then_some(id),
                name: name.to_owned(),
            })
        }
        "destroyworkspace" => Some(Event::WorkspaceDestroyed {
            id: payload.parse::<i64>().ok().filter(|id| *id > 0),
            name: payload.to_owned(),
        }),
        "destroyworkspacev2" => {
            let (id, name) = payload.split_once(',')?;
            let id = id.parse::<i64>().ok()?;
            Some(Event::WorkspaceDestroyed {
                id: (id > 0).then_some(id),
                name: name.to_owned(),
            })
        }
        "changeworkspaceid" => {
            let (old_id, new_id) = payload.split_once(',')?;
            let old_id = old_id.parse().ok()?;
            let new_id = new_id.parse().ok()?;
            (old_id > 0 && new_id > 0 && old_id != new_id)
                .then_some(Event::WorkspaceIdChanged { old_id, new_id })
        }
        "renameworkspace" => {
            let (id, name) = payload.split_once(',')?;
            let id = id.parse::<i64>().ok()?;
            Some(Event::WorkspaceRenamed {
                id: (id > 0).then_some(id)?,
                name: name.to_owned(),
            })
        }
        "moveworkspace" => {
            let (name, monitor) = payload.split_once(',')?;
            Some(Event::WorkspaceMoved {
                id: name.parse().ok()?,
                name: name.to_owned(),
                monitor: monitor.to_owned(),
            })
        }
        "moveworkspacev2" => {
            let mut fields = payload.splitn(3, ',');
            let id = fields.next()?.parse().ok()?;
            let name = fields.next()?.to_owned();
            let monitor = fields.next()?.to_owned();
            Some(Event::WorkspaceMoved { id, name, monitor })
        }
        "activewindow" => {
            // Legacy payload: CLASS,TITLE. The address arrives on activewindowv2.
            let (class, title) = payload.split_once(',').unwrap_or((payload, ""));
            Some(Event::ActiveWindowLegacy {
                class: class.to_owned(),
                title: title.to_owned(),
            })
        }
        "activewindowv2" => Some(Event::ActiveWindow {
            address: valid_address(payload.trim()),
        }),
        "openwindow" => {
            let mut fields = payload.splitn(4, ',');
            let address = valid_address(fields.next()?)?;
            let workspace = fields.next()?.to_owned();
            let class = fields.next()?.to_owned();
            let title = fields.next()?.to_owned();
            Some(Event::OpenWindow {
                address,
                workspace,
                class,
                title,
            })
        }
        "closewindow" => Some(Event::CloseWindow {
            address: valid_address(payload.trim())?,
        }),
        "movewindow" => {
            let (address, workspace) = payload.split_once(',')?;
            Some(Event::MoveWindow {
                address: valid_address(address)?,
                workspace: workspace.parse().ok(),
                workspace_name: workspace.to_owned(),
            })
        }
        "movewindowv2" => {
            let mut fields = payload.splitn(3, ',');
            let address = valid_address(fields.next()?)?;
            let workspace = fields.next()?.parse::<i64>().ok();
            let workspace_name = fields.next()?.to_owned();
            Some(Event::MoveWindow {
                address,
                workspace,
                workspace_name,
            })
        }
        "windowtitle" => Some(Event::WindowTitle {
            address: valid_address(payload.trim())?,
            title: String::new(),
        }),
        "windowtitlev2" => {
            let (address, title) = payload.split_once(',')?;
            Some(Event::WindowTitle {
                address: valid_address(address)?,
                title: title.to_owned(),
            })
        }
        "focusedmon" => {
            let (monitor, workspace) = payload.split_once(',')?;
            Some(Event::FocusedMonitor {
                monitor: monitor.to_owned(),
                workspace: workspace.to_owned(),
            })
        }
        "monitoradded" => Some(Event::MonitorAdded {
            name: payload.to_owned(),
        }),
        "monitoraddedv2" => {
            let mut fields = payload.splitn(3, ',');
            let _id = fields.next()?;
            let name = fields.next()?;
            Some(Event::MonitorAdded {
                name: name.to_owned(),
            })
        }
        "monitorremoved" => Some(Event::MonitorRemoved {
            name: payload.to_owned(),
        }),
        "activelayout" => {
            let (keyboard, layout) = payload.split_once(',')?;
            Some(Event::ActiveLayout {
                keyboard: keyboard.to_owned(),
                layout: layout.to_owned(),
            })
        }
        "configreloaded" => Some(Event::ConfigReloaded),
        "custom" => {
            let payload = payload.strip_prefix("rshell:workspace-drag:")?;
            let (phase, args) = payload.split_once(':').unwrap_or((payload, ""));
            match phase {
                "begin" => Some(Event::WorkspaceDragStarted {
                    address: valid_address(args),
                }),
                "end" => Some(Event::WorkspaceDragEnded {
                    position: parse_drag_position(args),
                }),
                _ => None,
            }
        }
        "changefloatingmode" => {
            let (address, floating) = payload.split_once(',')?;
            Some(Event::FloatChanged {
                address: valid_address(address)?,
                floating: floating.trim() == "1",
            })
        }
        _ => None,
    }
}

/// How the compositor expects a dispatch command.
///
/// Hyprland 0.57 moved the dispatcher to Lua. The old keyword syntax is a
/// Lua syntax error there, and the Lua dispatcher does not exist before it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatchSyntax {
    /// Hyprland before 0.57: `dispatch workspace 3`.
    Legacy,

    /// Hyprland 0.57 and newer: `dispatch hl.dsp.focus({ workspace = 3 })`.
    Lua,
}

impl DispatchSyntax {
    /// Pick the syntax for a reported version such as `0.57.2`.
    pub fn from_version(version: &str) -> Self {
        let mut parts = version.trim().split('.');
        let major = parts.next().and_then(|part| part.parse::<u32>().ok());
        let minor = parts.next().and_then(|part| part.parse::<u32>().ok());
        match (major, minor) {
            (Some(major), Some(minor)) if (major, minor) >= (0, 57) => Self::Lua,
            _ => Self::Legacy,
        }
    }

    /// The other syntax, used as a fallback when one command is rejected.
    pub fn other(self) -> Self {
        match self {
            Self::Legacy => Self::Lua,
            Self::Lua => Self::Legacy,
        }
    }
}

/// Ask the compositor which version it runs.
pub fn compositor_version(paths: &SocketPaths) -> Result<String, IpcError> {
    let raw: RawVersion = query_json(paths, "version")?;
    Ok(raw.version)
}

#[derive(Clone, Debug, PartialEq)]
struct BorderGradient {
    colors: Vec<u32>,
    degrees: i16,
}

impl BorderGradient {
    fn parse(value: &str) -> Option<Self> {
        let mut fields = value.split_whitespace();
        let angle = fields.next_back()?.strip_suffix("deg")?;
        let degrees = angle.parse().ok()?;
        let colors = fields
            .map(|color| {
                (color.len() == 8)
                    .then(|| u32::from_str_radix(color, 16).ok())
                    .flatten()
            })
            .collect::<Option<Vec<_>>>()?;
        (!colors.is_empty() && colors.len() <= 10).then_some(Self { colors, degrees })
    }

    fn config_value(&self) -> String {
        let mut stops = self
            .colors
            .iter()
            .map(|argb| format!("rgba({:08x})", argb.rotate_left(8)))
            .collect::<Vec<_>>();
        stops.push(format!("{}deg", self.degrees));
        stops.join(" ")
    }
}

const BORDER_OPTIONS: [&str; 2] = ["active_border", "inactive_border"];

#[derive(Deserialize)]
struct RawGradient {
    gradient: String,
}

/// Keep the original configured colors while rshell owns the override.
pub struct WallpaperBorders {
    original: [BorderGradient; 2],
    applied: [BorderGradient; 2],
}

pub fn update_wallpaper_borders(
    paths: &SocketPaths,
    accent: Option<crate::theme::Color>,
    lease: &mut Option<WallpaperBorders>,
) -> Result<(), IpcError> {
    if accent.is_none() && lease.is_none() {
        return Ok(());
    }
    let read = |name| {
        let gradient: RawGradient = query_json(paths, &format!("getoption general:col.{name}"))?;
        BorderGradient::parse(&gradient.gradient)
            .ok_or_else(|| IpcError::Protocol(format!("invalid gradient for {name}")))
    };
    let current = [read(BORDER_OPTIONS[0])?, read(BORDER_OPTIONS[1])?];
    let original = std::array::from_fn(|index| {
        if let Some(lease) = lease
            && current[index] == lease.applied[index]
        {
            lease.original[index].clone()
        } else {
            current[index].clone()
        }
    });
    let desired = accent.map(|color| {
        let gradient = |alpha, red, green, blue| BorderGradient {
            colors: vec![u32::from_be_bytes([alpha, red, green, blue])],
            degrees: 0,
        };
        [
            gradient(0xb2, color.red, color.green, color.blue),
            gradient(0xaa, color.red / 5, color.green / 5, color.blue / 5),
        ]
    });
    let target = desired.as_ref().unwrap_or(&original);
    if *target != current {
        let reply = request(
            paths,
            &format!(
                "eval hl.config({{ general = {{ col = {{ active_border = \"{}\", inactive_border = \"{}\" }} }} }})",
                target[0].config_value(),
                target[1].config_value()
            ),
        )?;
        if reply.trim() != "ok" {
            return Err(IpcError::Protocol(reply.trim().to_owned()));
        }
    }
    *lease = desired.map(|applied| WallpaperBorders { original, applied });
    Ok(())
}

/// Ask the compositor to focus a normal workspace.
pub fn dispatch_workspace(
    paths: &SocketPaths,
    id: u64,
    syntax: DispatchSyntax,
) -> Result<(), IpcError> {
    let command = workspace_dispatch_request(id, syntax);
    let reply = request(paths, &command)?;
    let reply = reply.trim();
    if reply == "ok" {
        Ok(())
    } else {
        Err(IpcError::Protocol(reply.to_owned()))
    }
}

/// Ask the compositor to switch the keyboard layout.
pub fn switch_keyboard_layout(paths: &SocketPaths) -> Result<KeyboardLayout, IpcError> {
    let no_keyboard = || IpcError::Protocol("Hyprland has no active keyboard".to_owned());
    let current = fetch_keyboard_layout(paths)?.ok_or_else(no_keyboard)?;
    if current.configured_layouts.is_some_and(|count| count < 2) {
        return Err(IpcError::Protocol(
            "Set at least two layouts in Hyprland to cycle them".to_owned(),
        ));
    }

    let reply = request(paths, "switchxkblayout all next")?;
    if reply.trim() != "ok" {
        return Err(IpcError::Protocol(reply.trim().to_owned()));
    }
    fetch_keyboard_layout(paths)?.ok_or_else(no_keyboard)
}

/// The request text that asks the compositor to focus a workspace.
fn workspace_dispatch_request(id: u64, syntax: DispatchSyntax) -> String {
    match syntax {
        DispatchSyntax::Legacy => format!("dispatch workspace {id}"),
        DispatchSyntax::Lua => format!("dispatch hl.dsp.focus({{ workspace = {id} }})"),
    }
}

/// Ask the compositor to focus a normal workspace, trying the other syntax.
///
/// The reported version decides the first attempt. The second attempt covers
/// a version that reports itself differently than it dispatches.
pub fn dispatch_workspace_compatible(
    paths: &SocketPaths,
    id: u64,
    syntax: DispatchSyntax,
) -> Result<(), IpcError> {
    match dispatch_workspace(paths, id, syntax) {
        Ok(()) => Ok(()),
        Err(primary) => match dispatch_workspace(paths, id, syntax.other()) {
            Ok(()) => Ok(()),
            Err(_) => Err(primary),
        },
    }
}

/// Ask the compositor to focus a specific window by address.
pub fn dispatch_activate_window(
    paths: &SocketPaths,
    address: &str,
    syntax: DispatchSyntax,
) -> Result<(), IpcError> {
    let address = valid_address(address)
        .ok_or_else(|| IpcError::Protocol("invalid window address".to_owned()))?;
    dispatch_window_command(paths, &activate_window_dispatch_request(&address, syntax))
}

fn dispatch_window_command(paths: &SocketPaths, command: &str) -> Result<(), IpcError> {
    let reply = request(paths, command)?;
    let reply = reply.trim();
    if reply == "ok" {
        Ok(())
    } else {
        Err(IpcError::Protocol(reply.to_owned()))
    }
}

/// The request text that asks the compositor to focus a window.
fn activate_window_dispatch_request(address: &str, syntax: DispatchSyntax) -> String {
    match syntax {
        DispatchSyntax::Legacy => format!("dispatch focuswindow address:{address}"),
        DispatchSyntax::Lua => {
            format!("dispatch hl.dsp.focus({{ window = \"address:{address}\" }})")
        }
    }
}

/// Ask the compositor to focus a window, trying the other syntax.
///
/// The reported version decides the first attempt. The second attempt covers
/// a version that reports itself differently than it dispatches.
pub fn dispatch_activate_window_compatible(
    paths: &SocketPaths,
    address: &str,
    syntax: DispatchSyntax,
) -> Result<(), IpcError> {
    match dispatch_activate_window(paths, address, syntax) {
        Ok(()) => Ok(()),
        Err(primary) => match dispatch_activate_window(paths, address, syntax.other()) {
            Ok(()) => Ok(()),
            Err(_) => Err(primary),
        },
    }
}

/// Read the active window only if it belongs to the requested workspace.
pub fn focused_address_on_workspace(
    paths: &SocketPaths,
    workspace: u64,
) -> Result<Option<String>, IpcError> {
    let window: RawClient = query_json(paths, "activewindow")?;
    Ok(window
        .workspace
        .filter(|current| u64::try_from(current.id) == Ok(workspace))
        .and_then(|_| valid_address(&window.address)))
}

const DOCK_MINIMIZED_WORKSPACE: &str = "special:rshell-minimized";

/// Hide the focused dock window, or restore and focus the selected window.
pub fn toggle_dock_window(
    paths: &SocketPaths,
    address: &str,
    syntax: DispatchSyntax,
) -> Result<(), IpcError> {
    let address = valid_address(address)
        .ok_or_else(|| IpcError::Protocol("invalid window address".to_owned()))?;
    let clients: Vec<RawClient> = query_json(paths, "clients")?;
    let client = clients
        .iter()
        .find(|client| valid_address(&client.address).as_ref() == Some(&address))
        .ok_or_else(|| IpcError::Protocol("the dock window is no longer available".to_owned()))?;
    if client
        .workspace
        .as_ref()
        .is_some_and(|workspace| workspace.name == DOCK_MINIMIZED_WORKSPACE)
    {
        let workspace: RawWorkspace = query_json(paths, "activeworkspace")?;
        if workspace.id <= 0 {
            return Err(IpcError::Protocol(
                "no active numbered workspace to restore to".to_owned(),
            ));
        }
        dispatch_window_move(paths, &address, &workspace.id.to_string(), syntax)?;
    } else {
        let focused: RawClient = query_json(paths, "activewindow")?;
        if valid_address(&focused.address).as_ref() == Some(&address) {
            return dispatch_window_move(paths, &address, DOCK_MINIMIZED_WORKSPACE, syntax);
        }
    }
    dispatch_activate_window_compatible(paths, &address, syntax)
}

fn dispatch_window_move(
    paths: &SocketPaths,
    address: &str,
    workspace: &str,
    syntax: DispatchSyntax,
) -> Result<(), IpcError> {
    let command = |syntax| match syntax {
        DispatchSyntax::Legacy => {
            format!("dispatch movetoworkspacesilent {workspace},address:{address}")
        }
        DispatchSyntax::Lua => format!(
            "dispatch hl.dsp.window.move({{ workspace = \"{workspace}\", window = \"address:{address}\", follow = false }})"
        ),
    };
    dispatch_window_command(paths, &command(syntax)).or_else(|primary| {
        dispatch_window_command(paths, &command(syntax.other())).map_err(|_| primary)
    })
}

#[derive(Debug, Default, Deserialize)]
struct RawVersion {
    #[serde(default)]
    version: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawWorkspace {
    #[serde(default)]
    id: i64,

    #[serde(default)]
    name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMonitor {
    #[serde(default)]
    id: i64,

    #[serde(default)]
    name: String,

    #[serde(default)]
    focused: bool,

    #[serde(default)]
    x: i64,

    #[serde(default)]
    y: i64,

    #[serde(default)]
    width: i64,

    #[serde(default)]
    height: i64,

    #[serde(default = "default_scale")]
    scale: f64,
}

fn default_scale() -> f64 {
    1.0
}

#[derive(Debug, Default, Deserialize)]
struct RawWorkspaceId {
    #[serde(default)]
    id: i64,

    #[serde(default)]
    name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawClient {
    #[serde(default)]
    at: [i64; 2],

    #[serde(default)]
    size: [i64; 2],

    #[serde(default)]
    address: String,

    #[serde(default)]
    title: String,

    #[serde(default)]
    class: String,

    #[serde(default)]
    workspace: Option<RawWorkspaceId>,

    #[serde(default)]
    monitor: Option<i64>,

    #[serde(default)]
    floating: bool,
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_hyprland_drag_minimum_size_keeps_pointer_inside_window() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            drag_minimum_size([-900, 20], [800, 500], [-500., 270.]),
            [412, 262]
        );
        assert_eq!(
            drag_minimum_size([0, 0], [800, 500], [799., -10.]),
            [800, 12]
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_native_drag_preview_supported_accepts_only_version_one() -> Result<()>
    {
        // -- Exec & Check
        for reply in ["1", "1\n", " 1 "] {
            assert!(native_drag_preview_supported(reply), "{reply:?}");
        }
        // Stock Hyprland answers an unknown request with an error message.
        for reply in ["", "0", "2", "10", "ok", "unknown request"] {
            assert!(!native_drag_preview_supported(reply), "{reply:?}");
        }

        Ok(())
    }

    #[test]
    fn test_services_hyprland_drag_preview_request_sends_fractions_and_flags() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            drag_preview_request("0xabc", 0.3, 50, false),
            "rshell-drag-preview 0xabc 0.3 0.5 0"
        );
        assert_eq!(
            drag_preview_request("0xabc", 1., 0, true),
            "rshell-drag-preview 0xabc 1 0 1"
        );
        // The patch rejects an elasticity above 1.
        assert_eq!(
            drag_preview_request("0xabc", 0.3, 250, false),
            "rshell-drag-preview 0xabc 0.3 1 0"
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_batch_succeeded_needs_one_ok_per_command() -> Result<()> {
        // -- Exec & Check
        for reply in ["okok", "ok\n\n\nok", "ok\n\n\nok\n", " ok ok "] {
            assert!(batch_succeeded(reply, 2), "{reply:?}");
        }
        for reply in [
            "",
            "ok",
            "okokok",
            "ok\n\n\ninvalid dispatcher",
            "invalid dispatcher\n\n\nok",
        ] {
            assert!(!batch_succeeded(reply, 2), "{reply:?}");
        }

        Ok(())
    }

    #[test]
    fn test_services_hyprland_from_raw_snapshot_fixture_keeps_titles_with_commas() -> Result<()> {
        // -- Exec
        let snapshot = decode_snapshot()?;

        // -- Check
        assert_eq!(snapshot.clients.len(), 1);
        assert_eq!(snapshot.clients[0].title, "notes, draft, final");
        assert_eq!(snapshot.clients[0].workspace, Some(2));
        assert_eq!(snapshot.clients[0].monitor, Some(0));
        assert_eq!(snapshot.focused_window.as_deref(), Some("0x55d1c3f0a2a0"));
        assert_eq!(snapshot.active_workspace, Some(1));

        Ok(())
    }

    #[test]
    fn test_services_hyprland_from_raw_snapshot_fixture_reads_monitors_and_workspaces() -> Result<()>
    {
        // -- Exec
        let snapshot = decode_snapshot()?;

        // -- Check
        assert_eq!(snapshot.monitors.len(), 1);
        assert_eq!(snapshot.monitors[0].name, "WAYLAND-1");
        assert!(snapshot.monitors[0].focused);
        assert_eq!(snapshot.monitors[0].width, 1280);
        assert_eq!(snapshot.workspaces.len(), 1);
        assert_eq!(snapshot.workspaces[0].id, 1);

        Ok(())
    }

    #[test]
    fn test_services_hyprland_client_from_raw_empty_active_window_has_no_focused_window()
    -> Result<()> {
        // -- Setup & Fixtures
        let raw: RawClient = serde_json::from_str("{}")?;

        // -- Exec & Check
        assert!(Client::from_raw(raw).is_none());

        Ok(())
    }

    #[test]
    fn test_services_hyprland_client_from_raw_rejects_invalid_addresses() -> Result<()> {
        // -- Exec & Check
        for address in ["", "0x", "0xzz", "not-hex"] {
            let raw = RawClient {
                address: address.to_owned(),
                ..Default::default()
            };
            assert!(Client::from_raw(raw).is_none(), "address {address:?}");
        }

        Ok(())
    }

    #[test]
    fn test_services_hyprland_client_from_raw_event_address_gains_snapshot_prefix() -> Result<()> {
        // -- Setup & Fixtures
        // The event stream reports the address without a prefix. Both forms
        // must name the same window.
        let raw = RawClient {
            address: "55d1c3f0a2a0".to_owned(),
            ..Default::default()
        };

        // -- Exec
        let client = Client::from_raw(raw).ok_or("Should accept a bare hex address")?;

        // -- Check
        assert_eq!(client.address, "0x55d1c3f0a2a0");
        assert_eq!(
            valid_address("0x55d1c3f0a2a0").as_deref(),
            Some("0x55d1c3f0a2a0")
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_valid_workspace_id_special_ids_are_not_addressable() -> Result<()> {
        // -- Exec & Check
        assert_eq!(valid_workspace_id(-99), None);
        assert_eq!(valid_workspace_id(0), None);
        assert_eq!(valid_workspace_id(3), Some(3));

        Ok(())
    }

    #[test]
    fn test_services_hyprland_border_gradient_parse_round_trips_to_hyprland_color_syntax()
    -> Result<()> {
        // -- Exec
        let gradient =
            BorderGradient::parse("b23584e4 aa1d1d20 45deg").ok_or("Should parse the gradient")?;

        // -- Check
        assert_eq!(
            gradient.config_value(),
            "rgba(3584e4b2) rgba(1d1d20aa) 45deg"
        );
        assert!(BorderGradient::parse("b23584e4 invalid 0deg").is_none());
        assert!(BorderGradient::parse("b23584e4").is_none());

        Ok(())
    }

    #[test]
    fn test_services_hyprland_update_wallpaper_borders_disable_preserves_external_border_change()
    -> Result<()> {
        use std::os::unix::net::UnixListener;

        // -- Setup & Fixtures
        let root = std::env::temp_dir().join(format!("rshell-border-test-{}", std::process::id()));
        let paths = SocketPaths::new(&root, "fixture");
        std::fs::create_dir_all(
            paths
                .command()
                .parent()
                .ok_or("Should have a socket directory")?,
        )?;
        let server = UnixListener::bind(paths.command())?;
        let thread = std::thread::Builder::new().spawn(move || -> crate::Result<()> {
            for (expected, reply) in [
                (
                    "getoption general:col.active_border",
                    r#"{"gradient":"b23584e4 0deg"}"#,
                ),
                (
                    "getoption general:col.inactive_border",
                    r#"{"gradient":"aa1d1d20 0deg"}"#,
                ),
                (
                    "active_border = \"rgba(c86432b2) 0deg\", inactive_border = \"rgba(28140aaa) 0deg\"",
                    "ok",
                ),
                (
                    "getoption general:col.active_border",
                    r#"{"gradient":"b2c86432 0deg"}"#,
                ),
                (
                    "getoption general:col.inactive_border",
                    r#"{"gradient":"aaffffff 0deg"}"#,
                ),
                (
                    "active_border = \"rgba(3584e4b2) 0deg\", inactive_border = \"rgba(ffffffaa) 0deg\"",
                    "ok",
                ),
            ] {
                let (mut connection, _) = server.accept()?;
                let mut command = String::new();
                connection.read_to_string(&mut command)?;
                assert!(command.contains(expected), "{command}");
                connection.write_all(reply.as_bytes())?;
            }
            Ok(())
        })?;
        let mut lease = None;
        let accent = crate::theme::Color::from_rgb(200, 100, 50);

        // -- Exec & Check
        update_wallpaper_borders(&paths, Some(accent), &mut lease)?;
        assert!(lease.is_some());
        update_wallpaper_borders(&paths, None, &mut lease)?;
        assert!(lease.is_none());
        thread
            .join()
            .map_err(|_| "Should join the compositor fixture thread")??;
        std::fs::remove_dir_all(root)?;

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_ignores_malformed_workspace_id_changes() -> Result<()> {
        // -- Exec & Check
        for line in [
            "changeworkspaceid>>5",
            "changeworkspaceid>>5,",
            "changeworkspaceid>>5,3,1",
            "changeworkspaceid>>five,3",
            "changeworkspaceid>>0,3",
            "changeworkspaceid>>5,-3",
            "changeworkspaceid>>5,4294967296",
            "changeworkspaceid>>5,5",
        ] {
            assert_eq!(parse_event(line), None, "{line}");
        }

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_workspace_v2_id_and_name() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_event("workspacev2>>3,3"),
            Some(Event::WorkspaceActivated {
                id: Some(3),
                name: "3".to_owned()
            })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_workspace_legacy_numeric_name() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_event("workspace>>7"),
            Some(Event::WorkspaceActivated {
                id: Some(7),
                name: "7".to_owned()
            })
        );
        assert_eq!(
            parse_event("workspace>>special:magic"),
            Some(Event::WorkspaceActivated {
                id: None,
                name: "special:magic".to_owned()
            })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_open_window_preserves_commas_in_title() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_event("openwindow>>0x1234abcd,2,foot,notes, draft, final"),
            Some(Event::OpenWindow {
                address: "0x1234abcd".to_owned(),
                workspace: "2".to_owned(),
                class: "foot".to_owned(),
                title: "notes, draft, final".to_owned(),
            })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_window_title_preserves_commas() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_event("windowtitlev2>>0x1234abcd,a, b, c"),
            Some(Event::WindowTitle {
                address: "0x1234abcd".to_owned(),
                title: "a, b, c".to_owned(),
            })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_rejects_malformed_payloads() -> Result<()> {
        // -- Exec & Check
        for line in [
            "workspacev2>>notanumber,3",
            "openwindow>>nothex,1,foot,title",
            "closewindow>>0x",
            "windowtitlev2>>0xzz,title",
            "movewindowv2>>0x12",
            "monitoraddedv2>>0",
            "no-separator",
        ] {
            assert_eq!(parse_event(line), None, "line {line:?}");
        }

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_ignores_unknown_events() -> Result<()> {
        // -- Exec & Check
        assert_eq!(parse_event("submap>>resize"), None);

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_active_layout_keyboard_and_layout() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_event("activelayout>>keyboard,English (US)"),
            Some(Event::ActiveLayout {
                keyboard: "keyboard".to_owned(),
                layout: "English (US)".to_owned(),
            })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_active_window_v2_address_and_empty_payload() -> Result<()>
    {
        // -- Exec & Check
        assert_eq!(
            parse_event("activewindowv2>>0xabc123"),
            Some(Event::ActiveWindow {
                address: Some("0xabc123".to_owned())
            })
        );
        assert_eq!(
            parse_event("activewindowv2>>"),
            Some(Event::ActiveWindow { address: None })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_monitor_names() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_event("monitoraddedv2>>1,DP-2,Some Monitor"),
            Some(Event::MonitorAdded {
                name: "DP-2".to_owned()
            })
        );
        assert_eq!(
            parse_event("monitorremoved>>DP-2"),
            Some(Event::MonitorRemoved {
                name: "DP-2".to_owned()
            })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_focused_monitor_workspace_name() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_event("focusedmon>>DP-2,4"),
            Some(Event::FocusedMonitor {
                monitor: "DP-2".to_owned(),
                workspace: "4".to_owned(),
            })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_parse_event_float_and_move() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_event("changefloatingmode>>0x12ab,1"),
            Some(Event::FloatChanged {
                address: "0x12ab".to_owned(),
                floating: true
            })
        );
        assert_eq!(
            parse_event("movewindowv2>>0x12ab,5,5"),
            Some(Event::MoveWindow {
                address: "0x12ab".to_owned(),
                workspace: Some(5),
                workspace_name: "5".to_owned()
            })
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_socket_paths_new_follows_instance_signature() -> Result<()> {
        // -- Exec
        let paths = SocketPaths::new(Path::new("/run/user/1000"), "abc_123");

        // -- Check
        assert_eq!(
            paths.command(),
            Path::new("/run/user/1000/hypr/abc_123/.socket.sock")
        );
        assert_eq!(
            paths.events(),
            Path::new("/run/user/1000/hypr/abc_123/.socket2.sock")
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_dispatch_syntax_from_version_follows_compositor_version() -> Result<()>
    {
        // -- Exec & Check
        assert_eq!(
            DispatchSyntax::from_version("0.56.1"),
            DispatchSyntax::Legacy
        );
        assert_eq!(DispatchSyntax::from_version("0.57.2"), DispatchSyntax::Lua);
        assert_eq!(DispatchSyntax::from_version("0.60.0"), DispatchSyntax::Lua);
        assert_eq!(DispatchSyntax::from_version("1.0.0"), DispatchSyntax::Lua);
        assert_eq!(
            DispatchSyntax::from_version("not a version"),
            DispatchSyntax::Legacy
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_workspace_dispatch_request_matches_compositor_syntax() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            workspace_dispatch_request(3, DispatchSyntax::Legacy),
            "dispatch workspace 3"
        );
        assert_eq!(
            workspace_dispatch_request(3, DispatchSyntax::Lua),
            "dispatch hl.dsp.focus({ workspace = 3 })"
        );

        Ok(())
    }

    #[test]
    fn test_services_hyprland_activate_window_dispatch_request_matches_compositor_syntax()
    -> Result<()> {
        // -- Setup & Fixtures
        let address = "0x55d1c3f0a2a0";

        // -- Exec & Check
        assert_eq!(
            activate_window_dispatch_request(address, DispatchSyntax::Legacy),
            format!("dispatch focuswindow address:{address}")
        );
        assert_eq!(
            activate_window_dispatch_request(address, DispatchSyntax::Lua),
            format!("dispatch hl.dsp.focus({{ window = \"address:{address}\" }})")
        );

        Ok(())
    }

    // -- Test Support

    /// Captured from Hyprland 0.57.2 in a live session.
    const WORKSPACES_JSON: &str = r#"[
        {
            "address": "1",
            "id": 1,
            "type": "normal",
            "name": "1",
            "monitor": "WAYLAND-1",
            "monitorID": 0,
            "windows": 0,
            "hasfullscreen": false,
            "lastwindow": "0x0",
            "lastwindowtitle": "",
            "ispersistent": false,
            "tiledLayout": "dwindle"
        }
    ]"#;

    const ACTIVE_WORKSPACE_JSON: &str = r#"{
        "address": "1",
        "id": 1,
        "type": "normal",
        "name": "1",
        "monitor": "WAYLAND-1",
        "monitorID": 0,
        "windows": 0,
        "hasfullscreen": false,
        "lastwindow": "0x0",
        "lastwindowtitle": "",
        "ispersistent": false,
        "tiledLayout": "dwindle"
    }"#;

    const MONITORS_JSON: &str = r#"[
        {
            "id": 0,
            "name": "WAYLAND-1",
            "description": "",
            "make": "",
            "model": "",
            "serial": "",
            "width": 1280,
            "height": 720,
            "physicalWidth": 0,
            "physicalHeight": 0,
            "refreshRate": 60.00000,
            "x": 0,
            "y": 0,
            "activeWorkspace": { "address": "1", "id": 1, "type": "normal", "name": "1" },
            "specialWorkspace": { "address": "", "type": "", "name": "" },
            "reserved": [0, 0, 0, 0],
            "scale": 1,
            "transform": 0,
            "focused": true,
            "dpmsStatus": true
        }
    ]"#;

    const CLIENTS_JSON: &str = r#"[
        {
            "address": "0x55d1c3f0a2a0",
            "mapped": true,
            "hidden": false,
            "at": [10, 10],
            "size": [800, 600],
            "workspace": { "id": 2, "name": "2" },
            "floating": false,
            "fullscreen": 0,
            "title": "notes, draft, final",
            "class": "foot",
            "initialClass": "foot",
            "monitor": 0
        }
    ]"#;

    const ACTIVE_WINDOW_JSON: &str = r#"{
        "address": "0x55d1c3f0a2a0",
        "mapped": true,
        "workspace": { "id": 2, "name": "2" },
        "title": "notes, draft, final",
        "class": "foot",
        "monitor": 0
    }"#;

    fn decode_snapshot() -> Result<Snapshot> {
        let workspaces: Vec<RawWorkspace> = serde_json::from_str(WORKSPACES_JSON)?;
        let monitors: Vec<RawMonitor> = serde_json::from_str(MONITORS_JSON)?;
        let clients: Vec<RawClient> = serde_json::from_str(CLIENTS_JSON)?;
        let active: RawWorkspace = serde_json::from_str(ACTIVE_WORKSPACE_JSON)?;
        let focused: RawClient = serde_json::from_str(ACTIVE_WINDOW_JSON)?;
        Ok(Snapshot {
            monitors: monitors.into_iter().filter_map(Monitor::from_raw).collect(),
            workspaces: workspaces
                .into_iter()
                .filter_map(Workspace::from_raw)
                .collect(),
            clients: clients.into_iter().filter_map(Client::from_raw).collect(),
            active_workspace: valid_workspace_id(active.id),
            focused_window: valid_address(&focused.address),
            keyboard_layout: None,
        })
    }
}

// endregion: --- Tests
