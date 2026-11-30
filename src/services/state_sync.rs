//! Confirmed compositor state from Hyprland snapshots and events.
//!
//! The session runtime delivers a snapshot taken after subscribing, then the
//! events that follow it. This module applies both to [`ShellState`] without
//! touching sockets or GPUI. Selection and titles always come from compositor
//! evidence, never from the click that requested the change.

use std::collections::{BTreeMap, BTreeSet};

use crate::domain::{Output, OutputIdentity, ShellState, Window, WindowId, Workspace, WorkspaceId};
use crate::services::hyprland::{Event, Monitor, Snapshot};

/// What the bar tells the user about the compositor connection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ConnectionStatus {
    /// The first connection attempt is in progress.
    #[default]
    Connecting,

    /// A snapshot and the event stream are live.
    Connected,

    /// No usable connection. `retrying` says whether the runtime keeps trying.
    Unavailable {
        reason: crate::Failure,
        retrying: bool,
    },
}

impl ConnectionStatus {
    /// Short label for the bar's status cluster.
    pub fn label(&self) -> Option<&str> {
        match self {
            Self::Connecting => Some("connecting"),
            Self::Connected => None,
            Self::Unavailable { retrying: true, .. } => Some("reconnecting"),
            Self::Unavailable {
                retrying: false, ..
            } => Some("offline"),
        }
    }
}

/// Tracks whether a runtime session has a usable compositor snapshot.
///
/// The runtime session starts when the event socket connects. Commands become
/// valid only after the matching snapshot arrives. A disconnect keeps the last
/// visible picture but removes the command session.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SessionAvailability {
    runtime_session: Option<u64>,
    snapshot_session: Option<u64>,
}

impl SessionAvailability {
    /// Record a newly connected runtime session. Returns false for a repeat.
    pub fn connected(&mut self, session: u64) -> bool {
        if self.runtime_session == Some(session) {
            return false;
        }
        self.runtime_session = Some(session);
        self.snapshot_session = None;
        true
    }

    /// Accept a snapshot only for the current runtime session.
    pub fn snapshot_received(&mut self, session: u64) -> bool {
        if self.runtime_session != Some(session) {
            return false;
        }
        self.snapshot_session = Some(session);
        true
    }

    /// Record a disconnect. Session zero is the initial failed connection.
    pub fn disconnected(&mut self, session: u64) -> bool {
        match self.runtime_session {
            Some(current) if current != session => false,
            Some(_) => {
                self.snapshot_session = None;
                true
            }
            None if session == 0 => {
                self.snapshot_session = None;
                true
            }
            None => false,
        }
    }

    pub fn is_runtime_session(&self, session: u64) -> bool {
        self.runtime_session == Some(session)
    }

    pub fn is_live(&self, session: u64) -> bool {
        self.runtime_session == Some(session) && self.snapshot_session == Some(session)
    }

    /// The session that may accept commands right now.
    pub fn command_session(&self) -> Option<u64> {
        self.snapshot_session
            .filter(|session| self.runtime_session == Some(*session))
    }
}

/// Replace the known outputs with a compositor monitor snapshot.
///
/// Removed outputs also lose their windows. This is hotplug behavior and does
/// not change the compositor session generation.
pub fn apply_monitors(state: &mut ShellState, monitors: &[Monitor]) {
    let surviving: BTreeSet<_> = monitors
        .iter()
        .map(|monitor| monitor.name.clone())
        .collect();
    let removed: Vec<_> = state
        .outputs()
        .map(|output| output.id().clone())
        .filter(|id| !surviving.contains(id.as_str()))
        .collect();
    for id in removed {
        state.remove_output(&id);
    }

    for monitor in monitors {
        state.add_output(Output::new(OutputIdentity::new(monitor.name.clone())));
    }
}

/// Replace the compositor-scoped picture with a fresh snapshot.
pub fn apply_snapshot(state: &mut ShellState, snapshot: &Snapshot) {
    state.clear_compositor_state();
    apply_monitors(state, &snapshot.monitors);

    for workspace in &snapshot.workspaces {
        let Some(id) = workspace_id(workspace.id) else {
            continue;
        };
        let workspace = Workspace::new(id, workspace_number(id)).with_name(workspace.name.clone());
        state.add_workspace(workspace);
    }

    let monitor_names: BTreeMap<i64, String> = snapshot
        .monitors
        .iter()
        .map(|monitor| (monitor.id, monitor.name.clone()))
        .collect();

    for client in &snapshot.clients {
        let workspace = client.workspace.and_then(workspace_id);
        let output = client
            .monitor
            .and_then(|id| monitor_names.get(&id).cloned())
            .map(OutputIdentity::new);

        let mut window = Window::new(
            WindowId::new(client.address.clone()),
            client.title.clone(),
            workspace,
            output,
        );
        if !client.class.is_empty() {
            window = window.with_app_id(client.class.clone());
        }
        state.add_window(window);
    }

    if let Some(workspace) = snapshot.active_workspace.and_then(workspace_id) {
        state.set_active_workspace(workspace);
    }

    if let Some(address) = &snapshot.focused_window {
        state.set_focused_window(Some(WindowId::new(address.clone())));
    }
}

/// Apply one event that arrived after the snapshot.
pub fn apply_event(state: &mut ShellState, event: &Event) {
    match event {
        Event::WorkspaceActivated { id, name } => {
            if let Some(id) = resolve_workspace(*id, name) {
                ensure_workspace(state, id, name);
                state.set_active_workspace(id);
            }
        }
        Event::WorkspaceCreated { id, name } => {
            if let Some(id) = resolve_workspace(*id, name) {
                ensure_workspace(state, id, name);
            }
        }
        Event::WorkspaceDestroyed { id, name } => {
            if let Some(id) = resolve_workspace(*id, name) {
                state.remove_workspace(id);
            }
        }
        Event::WorkspaceIdChanged { old_id, new_id } => {
            state.change_workspace_id(WorkspaceId::new(u64::from(*old_id)), *new_id);
        }
        Event::WorkspaceRenamed { id, name } => {
            if let Some(id) = workspace_id(*id) {
                ensure_workspace(state, id, name);
                state.set_workspace_name(id, Some(name.clone()));
            }
        }
        Event::WorkspaceMoved { id, name, .. } => {
            if let Some(id) = workspace_id(*id) {
                ensure_workspace(state, id, name);
                state.set_workspace_name(id, Some(name.clone()));
            }
        }
        Event::ActiveWindow { address } => {
            state.set_focused_window(address.clone().map(WindowId::new));
        }
        Event::ActiveWindowLegacy { class, title } => {
            // The legacy event has no address. The title and the class still
            // identify the window, so the confirmed focus follows them.
            if title.is_empty() {
                state.set_focused_window(None);
                return;
            }
            let matches: Vec<_> = state
                .windows()
                .filter(|window| window.title() == title)
                .collect();
            let found = matches
                .iter()
                .find(|window| window.app_id() == Some(class.as_str()))
                .or_else(|| matches.first())
                .map(|window| window.id().clone());
            if let Some(id) = found {
                state.set_focused_window(Some(id));
            }
        }
        Event::OpenWindow {
            address,
            workspace,
            class,
            title,
        } => {
            let workspace_id = workspace_id_from_name(workspace);
            if let Some(id) = workspace_id {
                ensure_workspace(state, id, workspace);
            }
            let mut window = Window::new(
                WindowId::new(address.clone()),
                title.clone(),
                workspace_id,
                None,
            );
            if !class.is_empty() {
                window = window.with_app_id(class.clone());
            }
            state.add_window(window);
        }
        Event::CloseWindow { address } => {
            state.remove_window(&WindowId::new(address.clone()));
        }
        Event::MoveWindow {
            address,
            workspace,
            workspace_name,
        } => {
            let workspace = workspace
                .and_then(workspace_id)
                .or_else(|| workspace_id_from_name(workspace_name));
            if let Some(id) = workspace {
                ensure_workspace(state, id, workspace_name);
            }
            state.set_window_workspace(&WindowId::new(address.clone()), workspace);
        }
        Event::WindowTitle { address, title } => {
            if !title.is_empty() {
                state.set_window_title(&WindowId::new(address.clone()), title.clone());
            }
        }
        Event::FocusedMonitor { workspace, .. } => {
            if let Some(id) = workspace_id_from_name(workspace) {
                ensure_workspace(state, id, workspace);
                state.set_active_workspace(id);
            }
        }
        Event::MonitorAdded { name } => {
            if !state.has_output(&OutputIdentity::new(name.clone())) {
                state.add_output(Output::new(OutputIdentity::new(name.clone())));
            }
        }
        Event::MonitorRemoved { name } => {
            state.remove_output(&OutputIdentity::new(name.clone()));
        }
        Event::WorkspaceDragStarted { .. } | Event::WorkspaceDragEnded { .. } => {}
        Event::ConfigReloaded => {
            // Monitor geometry is reconciled from a fresh compositor snapshot.
        }
        Event::FloatChanged { .. } => {
            // Float mode is per-workspace in the shell model. The bar does not
            // own it yet, so the event is acknowledged and not applied.
        }
        Event::ActiveLayout { .. } => {
            // Keyboard layout change acknowledged; no shell state owns it yet.
        }
    }
}

fn resolve_workspace(id: Option<i64>, name: &str) -> Option<WorkspaceId> {
    id.and_then(workspace_id)
        .or_else(|| workspace_id_from_name(name))
}

fn ensure_workspace(state: &mut ShellState, id: WorkspaceId, name: &str) {
    if state.has_workspace(id) {
        if !name.is_empty() {
            state.set_workspace_name(id, Some(name.to_owned()));
        }
        return;
    }
    let workspace = Workspace::new(id, workspace_number(id)).with_name(name.to_owned());
    state.add_workspace(workspace);
}

/// Hyprland workspace ids are signed. Only normal workspaces are addressable.
fn workspace_id(id: i64) -> Option<WorkspaceId> {
    u64::try_from(id)
        .ok()
        .filter(|id| *id > 0)
        .map(WorkspaceId::new)
}

/// A workspace name is numeric for normal workspaces.
fn workspace_id_from_name(name: &str) -> Option<WorkspaceId> {
    name.parse::<u64>()
        .ok()
        .filter(|id| *id > 0)
        .map(WorkspaceId::new)
}

fn workspace_number(id: WorkspaceId) -> u32 {
    u32::try_from(id.value()).unwrap_or(0)
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::hyprland::{Client, Workspace as SnapshotWorkspace};

    #[test]
    fn test_services_state_sync_command_session_disabled_until_snapshot_arrives() -> Result<()> {
        // -- Setup & Fixtures
        let mut availability = SessionAvailability::default();

        // -- Exec & Check
        assert!(availability.connected(4));
        assert_eq!(availability.command_session(), None);

        assert!(availability.snapshot_received(4));
        assert_eq!(availability.command_session(), Some(4));
        assert!(availability.is_live(4));

        Ok(())
    }

    #[test]
    fn test_services_state_sync_disconnected_disables_commands_without_advancing_session()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut availability = SessionAvailability::default();
        assert!(availability.connected(4));
        assert!(availability.snapshot_received(4));

        // -- Exec
        assert!(availability.disconnected(4));

        // -- Check
        assert_eq!(availability.command_session(), None);
        assert!(!availability.is_live(4));
        assert!(availability.is_runtime_session(4));

        Ok(())
    }

    #[test]
    fn test_services_state_sync_snapshot_received_new_session_rejects_previous_snapshot()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut availability = SessionAvailability::default();
        assert!(availability.connected(4));
        assert!(availability.snapshot_received(4));
        assert!(availability.connected(5));

        // -- Exec & Check
        assert!(!availability.snapshot_received(4));
        assert_eq!(availability.command_session(), None);
        assert!(availability.snapshot_received(5));
        assert_eq!(availability.command_session(), Some(5));

        Ok(())
    }

    #[test]
    fn test_services_state_sync_disconnected_initial_failed_connection_is_reported() -> Result<()> {
        // -- Setup & Fixtures
        let mut availability = SessionAvailability::default();

        // -- Exec & Check
        assert!(availability.disconnected(0));
        assert_eq!(availability.command_session(), None);

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_monitors_removes_outputs_and_updates_focus() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot());
        state.add_output(Output::new(OutputIdentity::new("DP-2")));

        let monitors = vec![Monitor {
            id: 1,
            name: "DP-2".to_owned(),
            focused: true,
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            scale: 2.0,
        }];

        // -- Exec
        apply_monitors(&mut state, &monitors);

        // -- Check
        assert_eq!(state.output_count(), 1);
        assert_eq!(
            state
                .outputs()
                .next()
                .ok_or("Should keep one output")?
                .id()
                .as_str(),
            "DP-2"
        );

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_snapshot_replaces_state_and_selects_confirmed_focus()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();

        // -- Exec
        apply_snapshot(&mut state, &snapshot());

        // -- Check
        assert_eq!(state.output_count(), 1);
        assert_eq!(state.workspace_count(), 2);
        assert_eq!(state.window_count(), 1);
        assert_eq!(state.active_workspace(), Some(WorkspaceId::new(2)));
        assert_eq!(
            state.focused_window().map(WindowId::as_str),
            Some("0xabc123")
        );
        let window = state
            .window(&WindowId::new("0xabc123"))
            .ok_or("Should have the snapshot window")?;
        assert_eq!(window.title(), "notes, draft, final");
        assert_eq!(window.app_id(), Some("foot"));
        assert_eq!(window.workspace(), Some(WorkspaceId::new(2)));
        assert_eq!(
            window.output().map(OutputIdentity::as_str),
            Some("WAYLAND-1")
        );

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_snapshot_replaces_previous_compositor_state() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot());

        let mut empty = snapshot();
        empty.workspaces.retain(|workspace| workspace.id == 1);
        empty.clients.clear();
        empty.focused_window = None;
        empty.active_workspace = Some(1);

        // -- Exec
        apply_snapshot(&mut state, &empty);

        // -- Check
        assert_eq!(state.window_count(), 0);
        assert_eq!(state.focused_window(), None);
        assert_eq!(state.workspace_count(), 1);
        assert_eq!(state.active_workspace(), Some(WorkspaceId::new(1)));

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_snapshot_does_not_insert_special_workspaces() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        let mut snapshot = snapshot();
        snapshot.workspaces.push(SnapshotWorkspace {
            id: -99,
            name: "special:magic".to_owned(),
        });

        // -- Exec
        apply_snapshot(&mut state, &snapshot);

        // -- Check
        assert_eq!(state.workspace_count(), 2);

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_workspace_activation_updates_selection() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot());

        // -- Exec
        apply_event(
            &mut state,
            &Event::WorkspaceActivated {
                id: Some(1),
                name: "1".to_owned(),
            },
        );

        // -- Check
        assert_eq!(state.active_workspace(), Some(WorkspaceId::new(1)));

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_workspace_id_change_preserves_windows_focus_and_float_mode()
    -> Result<()> {
        // -- Setup & Fixtures
        let event = crate::services::hyprland::parse_event("changeworkspaceid>>5,3")
            .ok_or("Should parse the workspace id change")?;
        let old_id = WorkspaceId::new(5);
        let new_id = WorkspaceId::new(3);
        let window_id = WindowId::new("0xabc123");

        // -- Exec & Check
        for name in ["5", "Notes", "05"] {
            let mut snapshot = snapshot();
            snapshot.workspaces[1].id = 5;
            snapshot.workspaces[1].name = name.to_owned();
            snapshot.clients[0].workspace = Some(5);
            snapshot.active_workspace = Some(5);
            let mut state = ShellState::default();
            apply_snapshot(&mut state, &snapshot);
            assert!(state.toggle_float(old_id));

            apply_event(&mut state, &event);
            apply_event(&mut state, &event);
            assert!(!state.has_workspace(old_id));
            assert_eq!(state.workspace_count(), 2);
            let workspace = state
                .workspace(new_id)
                .ok_or("Should have the renumbered workspace")?;
            assert_eq!(workspace.number(), 3);
            assert_eq!(workspace.name(), Some(if name == "5" { "3" } else { name }));
            assert_eq!(state.window_count(), 1);
            assert_eq!(
                state
                    .window(&window_id)
                    .ok_or("Should keep the window")?
                    .workspace(),
                Some(new_id)
            );
            assert_eq!(state.active_workspace(), Some(new_id));
            assert_eq!(state.focused_window(), Some(&window_id));
            assert_eq!(state.float_mode_owner(), Some(new_id));
        }

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_workspace_id_change_leaves_updated_snapshot_intact()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut snapshot = snapshot();
        snapshot.workspaces[1].id = 3;
        snapshot.workspaces[1].name = "3".to_owned();
        snapshot.clients[0].workspace = Some(3);
        snapshot.active_workspace = Some(3);
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot);
        let event = crate::services::hyprland::parse_event("changeworkspaceid>>5,3")
            .ok_or("Should parse the workspace id change")?;

        // -- Exec & Check
        apply_event(&mut state, &event);
        assert!(!state.has_workspace(WorkspaceId::new(5)));
        assert!(state.has_workspace(WorkspaceId::new(3)));
        assert_eq!(state.active_workspace(), Some(WorkspaceId::new(3)));
        assert_eq!(
            state.focused_window().map(WindowId::as_str),
            Some("0xabc123")
        );

        // A newer snapshot can also contain a different workspace at the old ID.
        let reused_id = WorkspaceId::new(5);
        state.add_workspace(Workspace::new(reused_id, 5));
        apply_event(&mut state, &event);
        assert!(state.has_workspace(reused_id));
        assert_eq!(state.window_count(), 1);
        assert_eq!(state.active_workspace(), Some(WorkspaceId::new(3)));

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_workspace_create_and_destroy_change_strip() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot());

        // -- Exec & Check
        apply_event(
            &mut state,
            &Event::WorkspaceCreated {
                id: Some(5),
                name: "5".to_owned(),
            },
        );
        assert!(state.has_workspace(WorkspaceId::new(5)));

        apply_event(
            &mut state,
            &Event::WorkspaceDestroyed {
                id: Some(5),
                name: "5".to_owned(),
            },
        );
        assert!(!state.has_workspace(WorkspaceId::new(5)));

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_window_title_and_focus_follow_events() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot());

        // -- Exec & Check
        apply_event(
            &mut state,
            &Event::WindowTitle {
                address: "0xabc123".to_owned(),
                title: "build, test, commit".to_owned(),
            },
        );
        assert_eq!(
            state
                .window(&WindowId::new("0xabc123"))
                .ok_or("Should have the window")?
                .title(),
            "build, test, commit"
        );

        apply_event(
            &mut state,
            &Event::ActiveWindow {
                address: Some("0xabc123".to_owned()),
            },
        );
        assert_eq!(
            state.focused_window().map(WindowId::as_str),
            Some("0xabc123")
        );

        apply_event(&mut state, &Event::ActiveWindow { address: None });
        assert_eq!(state.focused_window(), None);

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_closing_focused_window_clears_focus() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot());

        // -- Exec
        apply_event(
            &mut state,
            &Event::CloseWindow {
                address: "0xabc123".to_owned(),
            },
        );

        // -- Check
        assert_eq!(state.window_count(), 0);
        assert_eq!(state.focused_window(), None);

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_open_window_adds_real_window() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot());

        // -- Exec
        apply_event(
            &mut state,
            &Event::OpenWindow {
                address: "0xdef456".to_owned(),
                workspace: "1".to_owned(),
                class: "kitty".to_owned(),
                title: "shell, one".to_owned(),
            },
        );

        // -- Check
        let window = state
            .window(&WindowId::new("0xdef456"))
            .ok_or("Should add the opened window")?;
        assert_eq!(window.title(), "shell, one");
        assert_eq!(window.workspace(), Some(WorkspaceId::new(1)));

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_monitor_removal_drops_its_windows() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        apply_snapshot(&mut state, &snapshot());

        // -- Exec
        apply_event(
            &mut state,
            &Event::MonitorRemoved {
                name: "WAYLAND-1".to_owned(),
            },
        );

        // -- Check
        assert_eq!(state.output_count(), 0);
        assert_eq!(state.window_count(), 0);

        Ok(())
    }

    #[test]
    fn test_services_state_sync_apply_event_unknown_workspace_names_do_not_create_objects()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();

        // -- Exec
        apply_event(
            &mut state,
            &Event::WorkspaceActivated {
                id: None,
                name: "special:magic".to_owned(),
            },
        );

        // -- Check
        assert_eq!(state.workspace_count(), 0);

        Ok(())
    }

    // -- Test Support

    fn snapshot() -> Snapshot {
        Snapshot {
            monitors: vec![Monitor {
                id: 0,
                name: "WAYLAND-1".to_owned(),
                focused: true,
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
                scale: 1.0,
            }],
            workspaces: vec![
                SnapshotWorkspace {
                    id: 1,
                    name: "1".to_owned(),
                },
                SnapshotWorkspace {
                    id: 2,
                    name: "2".to_owned(),
                },
            ],
            clients: vec![Client {
                address: "0xabc123".to_owned(),
                title: "notes, draft, final".to_owned(),
                class: "foot".to_owned(),
                workspace: Some(2),
                monitor: Some(0),
            }],
            active_workspace: Some(2),
            focused_window: Some("0xabc123".to_owned()),
            keyboard_layout: None,
        }
    }
}

// endregion: --- Tests
