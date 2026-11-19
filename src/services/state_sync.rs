//! Hyprland → domain state synchronization.
//!
//! Bridges the S04 Hyprland IPC adapter into the S03 domain state and
//! coordinator. Adapter events produce effects (output/workspace/window
//! changes) applied to [`ShellState`] and actions (focus, float, etc.)
//! submitted to the [`Coordinator`]. All logic is pure Rust and testable
//! without a display or a live Hyprland session.
//!
//! The [`Coordinator`] owns confirmed [`ShellState`]; this sync applies
//! confirmed effects through it and routes results back so stale-session
//! results are rejected.

use std::io::{Read, Write};

use crate::application::Coordinator;
use crate::domain::{ActionRequest, ActionResult, SessionGeneration, ShellState};
use crate::services::hyprland::{EventEffect, EventResult, HyprlandAdapter, SocketIo};

/// Consumes Hyprland IPC output into domain state and coordinator actions.
#[allow(dead_code)]
pub struct HyprlandStateSync<S: Read + Write + SocketIo> {
    adapter: HyprlandAdapter<S>,
    coordinator: Coordinator,
}

#[allow(dead_code)]
impl<S: Read + Write + SocketIo> HyprlandStateSync<S> {
    pub fn new(adapter: HyprlandAdapter<S>) -> Self {
        Self {
            adapter,
            coordinator: Coordinator::new(),
        }
    }

    pub fn adapter(&self) -> &HyprlandAdapter<S> {
        &self.adapter
    }

    pub fn adapter_mut(&mut self) -> &mut HyprlandAdapter<S> {
        &mut self.adapter
    }

    pub fn state(&self) -> &ShellState {
        self.coordinator.state()
    }

    pub fn state_mut(&mut self) -> &mut ShellState {
        self.coordinator.state_mut()
    }

    pub fn coordinator(&self) -> &Coordinator {
        &self.coordinator
    }

    pub fn coordinator_mut(&mut self) -> &mut Coordinator {
        &mut self.coordinator
    }

    pub fn generation(&self) -> SessionGeneration {
        self.coordinator.state().session()
    }

    /// Apply a snapshot's effects to state and submit its actions to the
    /// coordinator. Returns the actions that were submitted.
    pub fn apply_snapshot(&mut self, result: &EventResult) -> Result<Vec<ActionRequest>, String> {
        self.apply_effects(result);
        let actions = self.adapter.build_actions(result);
        for request in &actions {
            self.coordinator
                .begin_action(request.action.clone())
                .map_err(|error| error.to_string())?;
        }
        Ok(actions)
    }

    /// Apply one event line's effects to state.
    pub fn apply_event_line(&mut self, name: &str, payload: &str) -> EventResult {
        let mut result = EventResult::new();
        self.adapter.apply_line(name, payload, &mut result);
        self.apply_effects(&result);
        result
    }

    fn apply_effects(&mut self, result: &EventResult) {
        let state = self.coordinator.state_mut();
        for effect in &result.effects {
            match effect {
                EventEffect::OutputAdded(id) => {
                    state.add_output(crate::domain::Output::new(id.clone()));
                }
                EventEffect::OutputChanged(id) => {
                    state.set_output_focused(id, true);
                }
                EventEffect::OutputRemoved(id) => {
                    state.remove_output(id);
                }
                EventEffect::WorkspaceAdded(id) => {
                    if !state.has_workspace(*id) {
                        let workspace = crate::domain::Workspace::new(*id, 0);
                        state.add_workspace(workspace);
                    }
                }
                EventEffect::WorkspaceRemoved(id) => {
                    state.remove_workspace(*id);
                }
                EventEffect::WorkspaceRenumbered(_id) => {
                    // Renumbering keeps identity and float ownership; handled
                    // by the coordinator/domain when a number change arrives.
                }
                EventEffect::WindowAdded(id, workspace) => {
                    if let Some(ws) = workspace
                        && !state.has_workspace(*ws)
                    {
                        let w = crate::domain::Workspace::new(*ws, 0);
                        state.add_workspace(w);
                    }
                    if !state.has_window(id) {
                        state.add_window(crate::domain::Window::new(id.clone(), "", None, None));
                    }
                }
                EventEffect::WindowRemoved(id) => {
                    state.remove_window(id);
                }
                EventEffect::WindowFocused(id) => {
                    state.focus_window(id);
                }
                EventEffect::FloatChanged(workspace) => {
                    state.toggle_float(*workspace);
                }
            }
        }
    }

    /// Apply a coordinator action result (completed or failed). Results from
    /// an obsolete session are ignored.
    pub fn apply_result(&mut self, result: ActionResult) -> bool {
        self.coordinator.apply_result(result)
    }

    /// Reconnect: advance the session generation and drop obsolete references.
    pub fn reconnect(&mut self) -> SessionGeneration {
        self.coordinator.reconnect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{NotificationId, OutputIdentity, Urgency, WindowId, WorkspaceId};
    use std::io::{self, BufRead, Read, Write};

    /// An in-memory fake socket for HyprlandAdapter tests.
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

    fn build_input(lines: &[(&str, &str)]) -> Vec<u8> {
        lines
            .iter()
            .flat_map(|(name, payload)| format!("{name}>>{payload}\n").into_bytes())
            .collect()
    }

    #[test]
    fn snapshot_applies_monitor_and_window_to_state() {
        let input = build_input(&[
            (
                "monitor",
                r#"{"name":"eDP-1","width":1920,"height":1080,"refreshRate":60,"transform":1,"scale":1.0,"focused":true}"#,
            ),
            (
                "openwindow",
                r#"{"address":"0x1","class":"kitty","title":"Term","workspace":"1","floating":false}"#,
            ),
            ("workspace", r#"{"id":1,"name":"1"}"#),
        ]);

        let adapter = crate::services::hyprland::HyprlandAdapter::new(
            FakeSocket::new(&input),
            SessionGeneration::INITIAL,
        );
        let mut sync = HyprlandStateSync::new(adapter);
        let result = sync.adapter_mut().snapshot().expect("snapshot succeeds");
        sync.apply_snapshot(&result).expect("actions accepted");

        assert!(sync.state().has_output(&OutputIdentity::new("eDP-1")));
        assert!(sync.state().has_window(&WindowId::new("0x1")));
        assert!(sync.state().has_workspace(WorkspaceId::new(1)));
    }

    #[test]
    fn close_window_removes_window_and_focus() {
        let input = build_input(&[(
            "openwindow",
            r#"{"address":"0x1","class":"kitty","title":"Term","workspace":"1","floating":false}"#,
        )]);

        let adapter = crate::services::hyprland::HyprlandAdapter::new(
            FakeSocket::new(&input),
            SessionGeneration::INITIAL,
        );
        let mut sync = HyprlandStateSync::new(adapter);
        let result = sync.adapter_mut().snapshot().expect("snapshot succeeds");
        sync.apply_snapshot(&result).expect("actions accepted");

        assert!(sync.state().has_window(&WindowId::new("0x1")));
        sync.apply_event_line("closewindow", r#"{"address":"0x1"}"#);
        assert!(!sync.state().has_window(&WindowId::new("0x1")));
        assert_eq!(sync.state().focused_window(), None);
    }

    #[test]
    fn reconnect_resets_state_and_generation() {
        let adapter = crate::services::hyprland::HyprlandAdapter::new(
            FakeSocket::new(&[]),
            SessionGeneration::INITIAL,
        );
        let mut sync = HyprlandStateSync::new(adapter);
        sync.state_mut()
            .add_output(crate::domain::Output::new(OutputIdentity::new("eDP-1")));
        assert_eq!(sync.state().output_count(), 1);

        let generation = sync.reconnect();
        assert_eq!(generation, SessionGeneration::INITIAL.next());
        assert_eq!(sync.state().output_count(), 0);
        assert_eq!(sync.coordinator().pending_len(), 0);
    }

    #[test]
    fn notification_owned_by_server_survives_reconnect() {
        let adapter = crate::services::hyprland::HyprlandAdapter::new(
            FakeSocket::new(&[]),
            SessionGeneration::INITIAL,
        );
        let mut sync = HyprlandStateSync::new(adapter);
        sync.state_mut()
            .add_notification(crate::domain::Notification::new(
                NotificationId::new("app", 1),
                "App",
                "Summary",
                "",
                Urgency::Normal,
            ));
        assert_eq!(sync.state().notifications().len(), 1);

        sync.reconnect();
        assert_eq!(sync.state().notifications().len(), 1);
    }

    #[test]
    fn obsolete_action_result_is_ignored() {
        let adapter = crate::services::hyprland::HyprlandAdapter::new(
            FakeSocket::new(&[]),
            SessionGeneration::INITIAL,
        );
        let mut sync = HyprlandStateSync::new(adapter);
        let gen_before = sync.generation();
        sync.reconnect();
        assert!(sync.generation() > gen_before);

        let applied = sync.apply_result(crate::domain::ActionResult::Completed {
            action: crate::domain::ActionId::new(1),
            generation: gen_before,
        });
        assert!(!applied);
    }
}
