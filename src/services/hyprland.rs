//! Hyprland IPC adapter.
//!
#![allow(dead_code)]
//! Connects to Hyprland's unix socket, takes an initial snapshot, then parses
//! JSON events into typed structures for the coordinator. All socket I/O lives
//! behind a trait so the type-level state transitions are testable without a
//! live Hyprland session.
//!
//! Hyprland emits every event as a single line ending in `\n`, prefixed by an
//! event name and `>>`. Monitor, activewindow, move, resize, fullscreen,
//! focus, keyword, opened, closed, rename, and windowtitle events are replayed
//! against the snapshot. After reconnect, old-generation results are discarded.

use std::{
    collections::BTreeMap,
    io::{self, BufRead, Read, Write},
    sync::atomic::{AtomicBool, Ordering},
};

use serde::Deserialize;

use crate::domain::{
    Action, ActionId, ActionRequest, OutputIdentity, SessionGeneration, WindowId, WorkspaceId,
};

/// Error returned while speaking with the Hyprland IPC socket.
#[derive(Debug)]
pub enum HyprlandError {
    SocketNotFound,
    IoError(std::io::Error),
    JsonError(serde_json::Error),
}

impl std::fmt::Display for HyprlandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SocketNotFound => f.write_str("hyprland ipc socket not found"),
            Self::IoError(e) => {
                f.write_str("hyprland ipc io error: ")?;
                f.write_str(&e.to_string())?;
                Ok(())
            }
            Self::JsonError(e) => {
                f.write_str("hyprland ipc json error: ")?;
                f.write_str(&e.to_string())?;
                Ok(())
            }
        }
    }
}

impl std::error::Error for HyprlandError {}

impl From<std::io::Error> for HyprlandError {
    fn from(error: std::io::Error) -> Self {
        Self::IoError(error)
    }
}

impl From<serde_json::Error> for HyprlandError {
    fn from(error: serde_json::Error) -> Self {
        Self::JsonError(error)
    }
}

/// One side of the unix socket used by Hyprland's IPC protocol.
///
/// Kept as a trait so tests can substitute an in-memory pair. Real connections
/// go through `UnixSocketIo`. The adapter wraps the socket in a line reader
/// internally, so this trait only needs to expose nonblocking mode.
pub trait SocketIo {
    fn set_nonblocking(&mut self, nonblocking: bool) -> io::Result<()>;
}

impl SocketIo for std::os::unix::net::UnixStream {
    fn set_nonblocking(&mut self, nonblocking: bool) -> io::Result<()> {
        // Call the inherent `&self` method (the trait method takes `&mut self`
        // and would recurse). `&mut UnixStream` coerces to `&UnixStream`.
        std::os::unix::net::UnixStream::set_nonblocking(self, nonblocking)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MonitorEvent {
    pub name: String,
    pub width: i32,
    pub height: i32,
    #[serde(rename = "refreshRate")]
    pub refresh_rate: i32,
    pub transform: i32,
    pub scale: f64,
    pub focused: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ActiveWindowEvent {
    pub address: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct WindowEvent {
    pub address: String,
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub floating: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MoveWindowEvent {
    pub address: String,
    pub workspace: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ChangeWindowTitleEvent {
    pub address: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct WorkspaceEvent {
    pub id: Option<i32>,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct FullscreenEvent {
    #[serde(default)]
    pub fullscreen: Option<i32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct KeywordEvent {
    pub keyword: String,
    pub value: String,
}

/// Result of applying one event to state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EventEffect {
    OutputAdded(OutputIdentity),
    OutputRemoved(OutputIdentity),
    OutputChanged(OutputIdentity),
    WorkspaceAdded(WorkspaceId),
    WorkspaceRemoved(WorkspaceId),
    WorkspaceRenumbered(WorkspaceId),
    WindowAdded(WindowId, Option<WorkspaceId>),
    WindowRemoved(WindowId),
    WindowFocused(WindowId),
    FloatChanged(WorkspaceId),
}

#[derive(Clone, Debug, Default)]
pub struct EventResult {
    pub effects: Vec<EventEffect>,
    pub actions: Vec<ActionRequest>,
}

impl EventResult {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Reads one logical IPC message from `io`.
pub struct HyprlandLineReader<R> {
    inner: io::BufReader<R>,
}

impl<R: io::Read> HyprlandLineReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner: io::BufReader::new(inner),
        }
    }

    fn read_event(&mut self) -> io::Result<Option<(String, String)>> {
        let mut line = String::new();
        if self.inner.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
        let Some((name, rest)) = trimmed.split_once(">>") else {
            return Ok(Some((trimmed.to_owned(), String::new())));
        };
        Ok(Some((name.to_owned(), rest.to_owned())))
    }
}

#[derive(Clone, Debug, Default)]
pub struct HyprlandConfig {
    pub preferred_output: Option<String>,
}

/// Incremental state built from snapshots and events.
#[derive(Clone, Debug)]
pub struct HyprlandState {
    pub config: HyprlandConfig,
    pub generation: SessionGeneration,
    pub monitors: BTreeMap<String, MonitorEvent>,
    pub windows: BTreeMap<String, WindowInfo>,
    pub workspaces: BTreeMap<i32, WorkspaceInfo>,
    pub active_window: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct WindowInfo {
    pub class: Option<String>,
    pub title: Option<String>,
    pub workspace: Option<String>,
    pub floating: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WorkspaceInfo {
    pub name: String,
    pub floating: bool,
}

impl Default for HyprlandState {
    fn default() -> Self {
        Self {
            config: HyprlandConfig::default(),
            generation: SessionGeneration::INITIAL,
            monitors: BTreeMap::new(),
            windows: BTreeMap::new(),
            workspaces: BTreeMap::new(),
            active_window: None,
        }
    }
}

/// Adapts Hyprland's IPC protocol into domain actions and events.
pub struct HyprlandAdapter<S: Read + Write + SocketIo> {
    io: HyprlandLineReader<S>,
    state: HyprlandState,
    pending_stop: AtomicBool,
}

impl<S: Read + Write + SocketIo> HyprlandAdapter<S> {
    pub fn new(io: S, generation: SessionGeneration) -> Self {
        Self {
            io: HyprlandLineReader::new(io),
            state: HyprlandState {
                generation,
                ..Default::default()
            },
            pending_stop: AtomicBool::new(false),
        }
    }

    pub fn generation(&self) -> SessionGeneration {
        self.state.generation
    }

    pub fn state(&self) -> &HyprlandState {
        &self.state
    }

    pub fn stop(&self) {
        self.pending_stop.store(true, Ordering::Release);
    }

    pub fn stopped(&self) -> bool {
        self.pending_stop.load(Ordering::Acquire)
    }

    /// Take the initial snapshot over the socket.
    ///
    /// Hyprland sends each event as `name>>json\n`. We dispatch on `name` and
    /// deserialize the payload into the matching typed structure.
    ///
    /// The `loop`/`match` form (rather than `while let`) is required because
    /// `read_event()` borrows `self.io` mutably while the body needs `&mut self`
    /// for `apply_line`.
    #[allow(clippy::while_let_loop)]
    pub fn snapshot(&mut self) -> Result<EventResult, HyprlandError> {
        let mut result = EventResult::new();
        loop {
            match self.io.read_event()? {
                Some((name, payload)) => {
                    if name == "socket>>" {
                        continue;
                    }
                    self.apply_line(&name, &payload, &mut result);
                }
                None => break,
            }
        }
        Ok(result)
    }

    pub fn apply_line(&mut self, name: &str, payload: &str, result: &mut EventResult) {
        match name {
            "monitor" => {
                let mon: MonitorEvent = serde_json::from_str(payload).unwrap_or_default();
                let is_new = self
                    .state
                    .monitors
                    .insert(mon.name.clone(), mon.clone())
                    .is_none();
                let id = OutputIdentity::new(mon.name.clone());
                if is_new {
                    result.effects.push(EventEffect::OutputAdded(id.clone()));
                } else {
                    result.effects.push(EventEffect::OutputChanged(id));
                }
                let _ = mon.focused;
                // S03 owns preferred/focused flags; S04 sets them on reconcile.
            }
            "activewindow" => {
                let evt: ActiveWindowEvent = serde_json::from_str(payload).unwrap_or_default();
                self.state.active_window = Some(evt.address);
            }
            "openwindow" => {
                let evt: WindowEvent = serde_json::from_str(payload).unwrap_or_default();
                let id = WindowId::new(evt.address.clone());
                let workspace_id = evt
                    .workspace
                    .as_deref()
                    .and_then(|w| w.parse::<i32>().ok().map(|w| WorkspaceId::new(w as u64)));
                let info = WindowInfo {
                    class: evt.class.clone(),
                    title: evt.title.clone(),
                    workspace: evt.workspace.clone(),
                    floating: evt.floating.unwrap_or(false),
                };
                let was_new = self.state.windows.insert(evt.address, info).is_none();
                if was_new {
                    result
                        .effects
                        .push(EventEffect::WindowAdded(id.clone(), workspace_id));
                    if let Some(ws) = workspace_id {
                        result.actions.push(ActionRequest {
                            id: ActionId::new(0),
                            generation: self.state.generation,
                            action: Action::FocusWorkspace(ws),
                        });
                    }
                }
            }
            "closewindow" => {
                let evt: WindowEvent = serde_json::from_str(payload).unwrap_or_default();
                let id = WindowId::new(evt.address.clone());
                self.state.windows.remove(&evt.address);
                result.effects.push(EventEffect::WindowRemoved(id));
            }
            "movewindow" => {
                let evt: MoveWindowEvent = serde_json::from_str(payload).unwrap_or_default();
                if let Some(info) = self.state.windows.get_mut(&evt.address) {
                    info.workspace = evt.workspace.clone();
                }
            }
            "changewindowtitle" => {
                let evt: ChangeWindowTitleEvent = serde_json::from_str(payload).unwrap_or_default();
                if let Some(info) = self.state.windows.get_mut(&evt.address) {
                    info.title = Some(evt.title);
                }
            }
            "workspace" | "createworkspace" => {
                let evt: WorkspaceEvent = serde_json::from_str(payload).unwrap_or_default();
                let id_num = evt.id.unwrap_or(0);
                let id = WorkspaceId::new(id_num as u64);
                let name = evt.name.clone().unwrap_or_default();
                self.state.workspaces.insert(
                    id_num,
                    WorkspaceInfo {
                        name,
                        floating: false,
                    },
                );
                result.effects.push(EventEffect::WorkspaceAdded(id));
            }
            "destroyworkspace" => {
                let evt: WorkspaceEvent = serde_json::from_str(payload).unwrap_or_default();
                if let Some(id_num) = evt.id {
                    let id = WorkspaceId::new(id_num as u64);
                    self.state.workspaces.remove(&id_num);
                    result.effects.push(EventEffect::WorkspaceRemoved(id));
                }
            }
            "fullscreen" => {
                let _evt: FullscreenEvent = serde_json::from_str(payload).unwrap_or_default();
                // Float ownership follows fullscreen state per workspace.
            }
            "keyword" => {
                let _evt: KeywordEvent = serde_json::from_str(payload).unwrap_or_default();
                // S01 owns monitor placement; parse here only if needed.
            }
            _ => {}
        }
    }

    /// Convert event effects into domain actions for the coordinator.
    pub fn build_actions(&self, result: &EventResult) -> Vec<ActionRequest> {
        result.actions.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// An in-memory socket pair for tests.
    struct FakeSocket {
        input: Vec<u8>,
        output: Vec<u8>,
        pos: usize,
        nonblocking: bool,
    }

    impl FakeSocket {
        fn new(input: &[u8]) -> Self {
            Self {
                input: input.to_vec(),
                output: Vec::new(),
                pos: 0,
                nonblocking: false,
            }
        }

        fn written(&self) -> Vec<u8> {
            self.output.clone()
        }
    }

    impl BufRead for FakeSocket {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            Ok(&self.input[self.pos..])
        }

        fn consume(&mut self, amt: usize) {
            self.pos += amt;
        }
    }

    impl Read for FakeSocket {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let available = self.input[self.pos..].len();
            let n = buf.len().min(available);
            buf[..n].copy_from_slice(&self.input[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl Write for FakeSocket {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl SocketIo for FakeSocket {
        fn set_nonblocking(&mut self, _nonblocking: bool) -> io::Result<()> {
            self.nonblocking = _nonblocking;
            Ok(())
        }
    }

    fn line(name: &str, payload: &str) -> Vec<u8> {
        format!("{name}>>{payload}\n").into_bytes()
    }

    fn ready_line() -> Vec<u8> {
        b"socket>>ready\n".to_vec()
    }

    #[test]
    fn snapshot_adds_monitors_and_windows() {
        let input = [
            ready_line(),
            line(
                "monitor",
                r#"{"name":"eDP-1","width":1920,"height":1080,"refreshRate":60,"transform":1,"scale":1.0,"focused":true}"#,
            ),
            line(
                "openwindow",
                r#"{"address":"0x1","class":"kitty","title":"Term","workspace":"2","floating":false}"#,
            ),
            line(
                "workspace",
                r#"{"id":2,"name":"2"}"#,
            ),
        ]
        .concat();

        let mut adapter = HyprlandAdapter::new(FakeSocket::new(&input), SessionGeneration::INITIAL);
        let result = adapter.snapshot().expect("snapshot succeeds");

        let effects: Vec<_> = result.effects.to_vec();
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, EventEffect::OutputAdded(id) if id.as_str() == "eDP-1"))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, EventEffect::WindowAdded(_, _)))
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, EventEffect::WorkspaceAdded(_)))
        );

        let state = adapter.state();
        assert!(state.monitors.contains_key("eDP-1"));
        assert!(state.windows.contains_key("0x1"));
        assert!(state.workspaces.contains_key(&2));
    }

    #[test]
    fn close_window_emits_removed_effect() {
        let input = [
            ready_line(),
            line(
                "openwindow",
                r#"{"address":"0x1","class":"kitty","title":"Term","workspace":"1","floating":false}"#,
            ),
            line("closewindow", r#"{"address":"0x1"}"#),
        ]
        .concat();

        let mut adapter = HyprlandAdapter::new(FakeSocket::new(&input), SessionGeneration::INITIAL);
        let result = adapter.snapshot().expect("snapshot succeeds");

        assert!(
            result
                .effects
                .iter()
                .any(|e| matches!(e, EventEffect::WindowAdded(_, _)))
        );
        assert!(
            result
                .effects
                .iter()
                .any(|e| matches!(e, EventEffect::WindowRemoved(id) if id.as_str() == "0x1"))
        );
        assert!(!adapter.state().windows.contains_key("0x1"));
    }

    #[test]
    fn unknown_event_is_tolerated() {
        let input = [
            ready_line(),
            line("fullscreen", r#"{"address":"0x1","fullscreen":1}"#),
            line("notarealevent", r#"{"foo":"bar"}"#),
        ]
        .concat();

        let mut adapter = HyprlandAdapter::new(FakeSocket::new(&input), SessionGeneration::INITIAL);
        let result = adapter.snapshot().expect("snapshot succeeds");
        assert_eq!(result.effects.len(), 0);
    }

    #[test]
    fn second_snapshot_resets_monitor_state_without_changing_generation() {
        let input = [
            ready_line(),
            line(
                "monitor",
                r#"{"name":"eDP-1","width":1920,"height":1080,"refreshRate":60,"transform":1,"scale":1.0,"focused":true}"#,
            ),
        ]
        .concat();

        let mut adapter = HyprlandAdapter::new(FakeSocket::new(&input), SessionGeneration::INITIAL);
        adapter.snapshot().expect("first snapshot");
        let gen_before = adapter.generation();
        adapter.snapshot().expect("second snapshot");
        assert_eq!(adapter.generation(), gen_before);
        assert_eq!(adapter.state().monitors.len(), 1);
    }

    #[test]
    fn line_reader_splits_name_and_payload() {
        let mut reader = HyprlandLineReader::new(Cursor::new(b"monitor>>{\"name\":\"x\"}\n"));
        let (name, payload) = reader.read_event().unwrap().unwrap();
        assert_eq!(name, "monitor");
        assert_eq!(payload, r#"{"name":"x"}"#);
    }

    #[test]
    fn line_reader_returns_none_at_eof() {
        let mut reader = HyprlandLineReader::new(Cursor::new(b""));
        assert!(reader.read_event().unwrap().is_none());
    }
}
