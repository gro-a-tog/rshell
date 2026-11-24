//! Application coordination.
//!
//! The coordinator owns confirmed domain state and a separate set of pending
//! actions. It turns user actions into typed requests for a service adapter and
//! applies the typed results that come back.
//!
//! This module contains no GPUI entities and performs no blocking work. Views
//! call the coordinator, service adapters consume its requests, and results are
//! applied through [`Coordinator::apply_result`].

use std::collections::BTreeMap;
use std::fmt;

use crate::domain::{
    Action, ActionId, ActionRequest, ActionResult, NotificationId, PanelKind, PanelState,
    SessionGeneration, ShellState, WindowId, WorkspaceId,
};

/// A rejected user action that the confirmed state cannot support.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandError {
    Workspace(WorkspaceId),
    Window(WindowId),
    Notification(NotificationId),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Workspace(id) => write!(f, "unknown workspace {id}"),
            Self::Window(id) => write!(f, "unknown window {id}"),
            Self::Notification(id) => write!(f, "unknown notification {id}"),
        }
    }
}

/// In-flight actions, kept separate from confirmed backend state.
#[derive(Debug, Default)]
struct PendingActions {
    entries: BTreeMap<ActionId, ActionRequest>,
}

impl PendingActions {
    fn insert(&mut self, request: ActionRequest) {
        self.entries.insert(request.id, request);
    }

    fn remove(&mut self, id: ActionId) -> Option<ActionRequest> {
        self.entries.remove(&id)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn clear(&mut self) {
        self.entries.clear();
    }

    fn take_all(&mut self) -> Vec<ActionRequest> {
        std::mem::take(&mut self.entries).into_values().collect()
    }
}

/// Coordinates user actions, confirmed state, and panel selection.
#[derive(Debug, Default)]
pub struct Coordinator {
    state: ShellState,
    panel: PanelState,
    pending: PendingActions,
    next_action_id: u64,
    last_error: Option<String>,
    last_failed_action: Option<Action>,
}

impl Coordinator {
    pub fn new() -> Self {
        Self {
            state: ShellState::new(),
            panel: PanelState::Closed,
            pending: PendingActions::default(),
            next_action_id: 1,
            last_error: None,
            last_failed_action: None,
        }
    }

    pub fn state(&self) -> &ShellState {
        &self.state
    }

    /// Adapter-facing access for applying a confirmed snapshot.
    pub fn state_mut(&mut self) -> &mut ShellState {
        &mut self.state
    }

    pub fn panel(&self) -> PanelState {
        self.panel
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// The action associated with the last visible command failure.
    pub fn last_failed_action(&self) -> Option<&Action> {
        self.last_failed_action.as_ref()
    }

    /// Record a command failure that happened before a request was pending.
    pub fn record_failure(&mut self, action: Action, message: impl Into<String>) {
        self.last_error = Some(message.into());
        self.last_failed_action = Some(action);
    }

    /// Toggle a panel. Panels are mutually exclusive, so this also closes any
    /// other open panel.
    pub fn toggle_panel(&mut self, kind: PanelKind) -> PanelState {
        self.panel = self.panel.toggle(kind);
        self.panel
    }

    pub fn close_panel(&mut self) -> PanelState {
        self.panel = self.panel.close();
        self.panel
    }

    /// Validate an action against confirmed state and register it as pending.
    pub fn begin_action(&mut self, action: Action) -> Result<ActionRequest, CommandError> {
        if let Err(error) = self.validate(&action) {
            let message = error.to_string();
            self.record_failure(action, message);
            return Err(error);
        }

        let id = ActionId::new(self.next_action_id);
        self.next_action_id = self.next_action_id.saturating_add(1);
        let request = ActionRequest {
            id,
            generation: self.state.session(),
            action,
        };
        self.pending.insert(request.clone());
        Ok(request)
    }

    /// Apply a typed service result.
    ///
    /// Results from an older session or for an action that is no longer pending
    /// are ignored. A failed result records the error and leaves confirmed state
    /// unchanged.
    pub fn apply_result(&mut self, result: ActionResult) -> bool {
        if result.generation() != self.state.session() {
            return false;
        }
        let Some(request) = self.pending.remove(result.action()) else {
            return false;
        };

        match result {
            ActionResult::Completed { .. } => {
                self.last_error = None;
                self.last_failed_action = None;
            }
            ActionResult::Failed { message, .. } => {
                self.last_error = Some(message);
                self.last_failed_action = Some(request.action);
            }
        }
        true
    }

    /// Focus a workspace: validate, mutate confirmed state, and complete the
    /// pending action in one call. Used by local UI (top bar workspace strip).
    pub fn focus_workspace(&mut self, id: WorkspaceId) -> bool {
        let action = Action::FocusWorkspace(id);
        let request = match self.begin_action(action) {
            Ok(r) => r,
            Err(_) => return false,
        };
        let ok = self.state.set_active_workspace(id);
        let _ = self.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });
        ok
    }

    /// Resolve every pending action as failed.
    ///
    /// A lost compositor session cannot confirm an older command. Confirmed
    /// state remains unchanged so the bar can keep showing the last snapshot.
    pub fn fail_pending(&mut self, message: impl Into<String>) -> Vec<ActionRequest> {
        let requests = self.pending.take_all();
        if let Some(request) = requests.last() {
            let message = message.into();
            self.record_failure(request.action.clone(), message);
        }
        requests
    }

    /// Replace the compositor session.
    ///
    /// Obsolete references, pending actions, panel selection, and errors are
    /// dropped. Results from the previous generation are ignored afterwards.
    pub fn reconnect(&mut self) -> SessionGeneration {
        let generation = self.state.reset_for_new_session();
        self.pending.clear();
        self.panel = PanelState::Closed;
        self.last_error = None;
        self.last_failed_action = None;
        generation
    }

    fn validate(&self, action: &Action) -> Result<(), CommandError> {
        match action {
            Action::FocusWorkspace(id) | Action::ToggleFloat(id) => {
                if self.state.has_workspace(*id) {
                    Ok(())
                } else {
                    Err(CommandError::Workspace(*id))
                }
            }
            Action::ActivateWindow(id) => {
                if self.state.has_window(id) {
                    Ok(())
                } else {
                    Err(CommandError::Window(id.clone()))
                }
            }
            Action::ActivateNotification(id) | Action::DismissNotification(id) => {
                if self.state.has_notification(id) {
                    Ok(())
                } else {
                    Err(CommandError::Notification(id.clone()))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        Notification, NotificationId, Output, OutputIdentity, Urgency, WindowId, Workspace,
    };

    fn seed(coordinator: &mut Coordinator) -> (WorkspaceId, WindowId) {
        let output = OutputIdentity::new("output-a");
        let workspace = WorkspaceId::new(1);
        let window = WindowId::new("window-a");

        coordinator
            .state_mut()
            .add_output(Output::new(output.clone()));
        coordinator
            .state_mut()
            .add_workspace(Workspace::new(workspace, 1));
        coordinator
            .state_mut()
            .add_window(crate::domain::Window::new(
                window.clone(),
                "Terminal",
                Some(workspace),
                Some(output),
            ));
        (workspace, window)
    }

    #[test]
    fn toggling_a_panel_reopens_it_after_closing() {
        let mut coordinator = Coordinator::new();
        assert_eq!(
            coordinator.toggle_panel(PanelKind::Controls),
            PanelState::Controls
        );
        assert_eq!(
            coordinator.toggle_panel(PanelKind::Controls),
            PanelState::Closed
        );
        assert_eq!(
            coordinator.toggle_panel(PanelKind::Controls),
            PanelState::Controls
        );
        assert_eq!(
            coordinator.toggle_panel(PanelKind::Notifications),
            PanelState::Notifications
        );
        assert_eq!(coordinator.panel(), PanelState::Notifications);
    }

    #[test]
    fn a_result_from_an_old_session_is_ignored() {
        let mut coordinator = Coordinator::new();
        let (workspace, _) = seed(&mut coordinator);
        let request = coordinator
            .begin_action(Action::FocusWorkspace(workspace))
            .expect("action should be accepted");
        assert_eq!(coordinator.pending_len(), 1);

        let generation = coordinator.reconnect();
        assert!(request.generation < generation);

        let applied = coordinator.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });
        assert!(!applied);
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(coordinator.last_error(), None);
    }

    #[test]
    fn a_failed_command_records_an_error_and_leaves_state_unchanged() {
        let mut coordinator = Coordinator::new();
        let (workspace, _) = seed(&mut coordinator);
        let before = coordinator.state().workspace_count();
        let request = coordinator
            .begin_action(Action::FocusWorkspace(workspace))
            .expect("action should be accepted");
        assert_eq!(coordinator.pending_len(), 1);

        let applied = coordinator.apply_result(ActionResult::Failed {
            action: request.id,
            generation: request.generation,
            message: "socket closed".to_owned(),
        });
        assert!(applied);
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(coordinator.last_error(), Some("socket closed"));
        assert_eq!(
            coordinator.last_failed_action(),
            Some(&Action::FocusWorkspace(workspace))
        );
        assert_eq!(coordinator.state().workspace_count(), before);
    }

    #[test]
    fn a_confirmed_result_clears_the_previous_error() {
        let mut coordinator = Coordinator::new();
        let (workspace, _) = seed(&mut coordinator);
        let failed = coordinator
            .begin_action(Action::FocusWorkspace(workspace))
            .expect("action should be accepted");
        coordinator.apply_result(ActionResult::Failed {
            action: failed.id,
            generation: failed.generation,
            message: "transient failure".to_owned(),
        });
        assert!(coordinator.last_error().is_some());

        let confirmed = coordinator
            .begin_action(Action::FocusWorkspace(workspace))
            .expect("action should be accepted");
        assert!(coordinator.apply_result(ActionResult::Completed {
            action: confirmed.id,
            generation: confirmed.generation,
        }));
        assert_eq!(coordinator.last_error(), None);
    }

    #[test]
    fn an_action_for_a_removed_window_is_rejected() {
        let mut coordinator = Coordinator::new();
        let (_, window) = seed(&mut coordinator);
        coordinator.state_mut().remove_window(&window);

        let error = coordinator
            .begin_action(Action::ActivateWindow(window.clone()))
            .expect_err("removed window must not be actioned");
        assert_eq!(error, CommandError::Window(window.clone()));
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(coordinator.last_error(), Some("unknown window window-a"));
        assert_eq!(
            coordinator.last_failed_action(),
            Some(&Action::ActivateWindow(window.clone()))
        );
    }

    #[test]
    fn a_failed_request_does_not_move_the_confirmed_workspace() {
        let mut coordinator = Coordinator::new();
        let (workspace, _) = seed(&mut coordinator);
        coordinator.state_mut().set_active_workspace(workspace);

        let request = coordinator
            .begin_action(Action::FocusWorkspace(WorkspaceId::new(9)))
            .expect_err("an unknown workspace must be rejected");
        assert_eq!(request, CommandError::Workspace(WorkspaceId::new(9)));
        assert_eq!(coordinator.state().active_workspace(), Some(workspace));
    }

    #[test]
    fn a_disconnect_resolves_pending_actions_as_failed() {
        let mut coordinator = Coordinator::new();
        let (workspace, _) = seed(&mut coordinator);
        coordinator
            .begin_action(Action::FocusWorkspace(workspace))
            .expect("action should be accepted");

        let failed = coordinator.fail_pending("the compositor connection ended");
        assert_eq!(failed.len(), 1);
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(
            coordinator.last_error(),
            Some("the compositor connection ended")
        );
        assert_eq!(
            coordinator.last_failed_action(),
            Some(&Action::FocusWorkspace(workspace))
        );
    }

    #[test]
    fn reconnecting_clears_obsolete_references_and_pending_actions() {
        let mut coordinator = Coordinator::new();
        let (workspace, window) = seed(&mut coordinator);
        coordinator.state_mut().add_notification(Notification::new(
            NotificationId::new("app", 1),
            "App",
            "Summary",
            "",
            Urgency::Normal,
        ));
        assert!(coordinator.state_mut().focus_window(&window));
        coordinator.toggle_panel(PanelKind::Notifications);
        let request = coordinator
            .begin_action(Action::FocusWorkspace(workspace))
            .expect("action should be accepted");

        let generation = coordinator.reconnect();
        assert!(request.generation < generation);
        assert_eq!(coordinator.state().output_count(), 0);
        assert_eq!(coordinator.state().workspace_count(), 0);
        assert_eq!(coordinator.state().window_count(), 0);
        assert_eq!(coordinator.state().focused_window(), None);
        assert_eq!(coordinator.state().notifications().len(), 1);
        assert_eq!(coordinator.panel(), PanelState::Closed);
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(coordinator.last_error(), None);

        let old = coordinator.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });
        assert!(!old);
    }

    #[test]
    fn an_action_that_is_not_pending_is_not_applied() {
        let mut coordinator = Coordinator::new();
        let (workspace, _) = seed(&mut coordinator);
        let request = coordinator
            .begin_action(Action::FocusWorkspace(workspace))
            .expect("action should be accepted");
        let applied = coordinator.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });
        assert!(applied);

        let replayed = coordinator.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });
        assert!(!replayed);
    }
}
