//! Confirmed compositor state from Hyprland snapshots and events.
//!
//! The session runtime delivers a snapshot taken after subscribing, then the
//! events that follow it. This module applies both to [`ShellState`] without
//! touching sockets or GPUI. Selection and titles always come from compositor
//! evidence, never from the click that requested the change.

use std::collections::BTreeMap;

use crate::domain::{Output, OutputIdentity, ShellState, Window, WindowId, Workspace, WorkspaceId};
use crate::services::hyprland::{Event, Snapshot};

/// What the bar tells the user about the compositor connection.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ConnectionStatus {
    /// The first connection attempt is in progress.
    #[default]
    Connecting,
    /// A snapshot and the event stream are live.
    Connected,
    /// No usable connection. `retrying` says whether the runtime keeps trying.
    Unavailable { reason: String, retrying: bool },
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

/// Replace the compositor-scoped picture with a fresh snapshot.
///
/// Notifications survive because they belong to the notification server.
pub fn apply_snapshot(state: &mut ShellState, snapshot: &Snapshot) {
    state.clear_compositor_state();

    for monitor in &snapshot.monitors {
        let mut output = Output::new(OutputIdentity::new(monitor.name.clone()));
        output.set_focused(monitor.focused);
        state.add_output(output);
    }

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
            let workspace = workspace_id_from_name(workspace);
            let mut window = Window::new(
                WindowId::new(address.clone()),
                title.clone(),
                workspace,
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
            state.set_window_workspace(&WindowId::new(address.clone()), workspace);
        }
        Event::WindowTitle { address, title } => {
            if !title.is_empty() {
                state.set_window_title(&WindowId::new(address.clone()), title.clone());
            }
        }
        Event::FocusedMonitor { monitor, workspace } => {
            state.set_focused_output(Some(&OutputIdentity::new(monitor.clone())));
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
        Event::FloatChanged { .. } => {
            // Float mode is per-workspace in the shell model. The bar does not
            // own it yet, so the event is acknowledged and not applied.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Notification, NotificationId, Urgency};
    use crate::services::hyprland::{Client, Monitor, Workspace as SnapshotWorkspace};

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
                active_workspace: Some(2),
            }],
            workspaces: vec![
                SnapshotWorkspace {
                    id: 1,
                    name: "1".to_owned(),
                    monitor: "WAYLAND-1".to_owned(),
                    windows: 0,
                },
                SnapshotWorkspace {
                    id: 2,
                    name: "2".to_owned(),
                    monitor: "WAYLAND-1".to_owned(),
                    windows: 1,
                },
            ],
            clients: vec![Client {
                address: "0xabc123".to_owned(),
                title: "notes, draft, final".to_owned(),
                class: "foot".to_owned(),
                workspace: Some(2),
                monitor: Some(0),
                floating: false,
            }],
            active_workspace: Some(2),
            focused_window: Some("0xabc123".to_owned()),
        }
    }

    #[test]
    fn snapshot_replaces_state_and_selects_confirmed_focus() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());

        assert_eq!(state.output_count(), 1);
        assert_eq!(state.workspace_count(), 2);
        assert_eq!(state.window_count(), 1);
        assert_eq!(state.active_workspace(), Some(WorkspaceId::new(2)));
        assert_eq!(
            state.focused_window().map(WindowId::as_str),
            Some("0xabc123")
        );
        let window = state.window(&WindowId::new("0xabc123")).unwrap();
        assert_eq!(window.title(), "notes, draft, final");
        assert_eq!(window.app_id(), Some("foot"));
        assert_eq!(window.workspace(), Some(WorkspaceId::new(2)));
        assert_eq!(
            window.output().map(OutputIdentity::as_str),
            Some("WAYLAND-1")
        );
    }

    #[test]
    fn snapshot_keeps_notifications() {
        let mut state = ShellState::new();
        state.add_notification(Notification::new(
            NotificationId::new("app", 1),
            "App",
            "Summary",
            "",
            Urgency::Normal,
        ));
        apply_snapshot(&mut state, &snapshot());
        assert_eq!(state.notifications().len(), 1);
    }

    #[test]
    fn snapshot_replaces_previous_compositor_state() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());

        let mut empty = snapshot();
        empty.workspaces.retain(|workspace| workspace.id == 1);
        empty.clients.clear();
        empty.focused_window = None;
        empty.active_workspace = Some(1);
        apply_snapshot(&mut state, &empty);

        assert_eq!(state.window_count(), 0);
        assert_eq!(state.focused_window(), None);
        assert_eq!(state.workspace_count(), 1);
        assert_eq!(state.active_workspace(), Some(WorkspaceId::new(1)));
    }

    #[test]
    fn special_workspaces_are_not_inserted() {
        let mut state = ShellState::new();
        let mut snapshot = snapshot();
        snapshot.workspaces.push(SnapshotWorkspace {
            id: -99,
            name: "special:magic".to_owned(),
            monitor: "WAYLAND-1".to_owned(),
            windows: 3,
        });
        apply_snapshot(&mut state, &snapshot);
        assert_eq!(state.workspace_count(), 2);
    }

    #[test]
    fn workspace_activation_updates_selection_from_events() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());
        apply_event(
            &mut state,
            &Event::WorkspaceActivated {
                id: Some(1),
                name: "1".to_owned(),
            },
        );
        assert_eq!(state.active_workspace(), Some(WorkspaceId::new(1)));
    }

    #[test]
    fn workspace_create_and_destroy_events_change_the_strip() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());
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
    }

    #[test]
    fn window_title_and_focus_follow_events() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());

        apply_event(
            &mut state,
            &Event::WindowTitle {
                address: "0xabc123".to_owned(),
                title: "build, test, commit".to_owned(),
            },
        );
        assert_eq!(
            state.window(&WindowId::new("0xabc123")).unwrap().title(),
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
    }

    #[test]
    fn closing_the_focused_window_clears_focus() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());
        apply_event(
            &mut state,
            &Event::CloseWindow {
                address: "0xabc123".to_owned(),
            },
        );
        assert_eq!(state.window_count(), 0);
        assert_eq!(state.focused_window(), None);
    }

    #[test]
    fn open_window_event_adds_a_real_window() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());
        apply_event(
            &mut state,
            &Event::OpenWindow {
                address: "0xdef456".to_owned(),
                workspace: "1".to_owned(),
                class: "kitty".to_owned(),
                title: "shell, one".to_owned(),
            },
        );
        let window = state.window(&WindowId::new("0xdef456")).unwrap();
        assert_eq!(window.title(), "shell, one");
        assert_eq!(window.workspace(), Some(WorkspaceId::new(1)));
    }

    #[test]
    fn monitor_removal_drops_its_windows() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());
        apply_event(
            &mut state,
            &Event::MonitorRemoved {
                name: "WAYLAND-1".to_owned(),
            },
        );
        assert_eq!(state.output_count(), 0);
        assert_eq!(state.window_count(), 0);
    }

    #[test]
    fn focused_monitor_sets_exactly_one_focused_output() {
        let mut state = ShellState::new();
        apply_snapshot(&mut state, &snapshot());
        state.add_output(Output::new(OutputIdentity::new("DP-2")));

        apply_event(
            &mut state,
            &Event::FocusedMonitor {
                monitor: "DP-2".to_owned(),
                workspace: "2".to_owned(),
            },
        );

        let focused: Vec<_> = state
            .outputs()
            .filter(|output| output.is_focused())
            .map(|output| output.id().as_str())
            .collect();
        assert_eq!(focused, vec!["DP-2"]);
    }

    #[test]
    fn unknown_workspace_names_do_not_create_objects() {
        let mut state = ShellState::new();
        apply_event(
            &mut state,
            &Event::WorkspaceActivated {
                id: None,
                name: "special:magic".to_owned(),
            },
        );
        assert_eq!(state.workspace_count(), 0);
    }
}
