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

use derive_more::Display;

use crate::Error;
use crate::Failure;
use crate::domain::{
    Action, ActionId, ActionRequest, ActionResult, SessionGeneration, ShellState, WindowId,
    WorkspaceId,
};

/// A rejected user action that the confirmed state cannot support.
#[derive(Clone, Debug, Display, Eq, PartialEq)]
pub enum CommandError {
    #[display("unknown workspace {_0}")]
    Workspace(WorkspaceId),
    #[display("unknown window {_0}")]
    Window(WindowId),
}

impl std::error::Error for CommandError {}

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

    #[cfg(test)]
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

/// Coordinates user actions and confirmed state.
#[derive(Debug)]
pub struct Coordinator {
    state: ShellState,
    pending: PendingActions,
    next_action_id: u64,
    last_error: Option<Failure>,
    last_failed_action: Option<Action>,
}

impl Default for Coordinator {
    fn default() -> Self {
        Self {
            state: ShellState::default(),
            pending: PendingActions::default(),
            next_action_id: 1,
            last_error: None,
            last_failed_action: None,
        }
    }
}

impl Coordinator {
    pub fn state(&self) -> &ShellState {
        &self.state
    }

    /// Adapter-facing access for applying a confirmed snapshot.
    pub fn state_mut(&mut self) -> &mut ShellState {
        &mut self.state
    }

    #[cfg(test)]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn last_error(&self) -> Option<&Failure> {
        self.last_error.as_ref()
    }

    /// The action associated with the last visible command failure.
    pub fn last_failed_action(&self) -> Option<&Action> {
        self.last_failed_action.as_ref()
    }

    /// Record a command failure that happened before a request was pending.
    pub fn record_failure(&mut self, action: Action, message: impl Into<Failure>) {
        self.last_error = Some(message.into());
        self.last_failed_action = Some(action);
    }

    /// Validate an action against confirmed state and register it as pending.
    pub fn begin_action(&mut self, action: Action) -> Result<ActionRequest, CommandError> {
        if let Err(error) = self.validate(&action) {
            self.record_failure(action, Error::custom_from_err(error.clone()));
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

    /// Resolve every pending action as failed.
    ///
    /// A lost compositor session cannot confirm an older command. Confirmed
    /// state remains unchanged so the bar can keep showing the last snapshot.
    pub fn fail_pending(&mut self, message: impl Into<Failure>) -> Vec<ActionRequest> {
        let requests = self.pending.take_all();
        if let Some(request) = requests.last() {
            let message = message.into();
            self.record_failure(request.action.clone(), message);
        }
        requests
    }

    /// Replace the compositor session.
    ///
    /// Obsolete references, pending actions, and errors are dropped. Results
    /// from the previous generation are ignored afterwards.
    pub fn reconnect(&mut self) -> SessionGeneration {
        let generation = self.state.reset_for_new_session();
        self.pending.clear();
        self.last_error = None;
        self.last_failed_action = None;
        generation
    }

    fn validate(&self, action: &Action) -> Result<(), CommandError> {
        match action {
            Action::FocusWorkspace(id) => {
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
        }
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::domain::{Output, OutputIdentity, WindowId, Workspace};

    #[test]
    fn test_application_apply_result_from_old_session_is_ignored() -> Result<()> {
        // -- Setup & Fixtures
        let mut coordinator = Coordinator::default();
        let (workspace, _) = seed(&mut coordinator);
        let request = coordinator.begin_action(Action::FocusWorkspace(workspace))?;
        assert_eq!(coordinator.pending_len(), 1);
        let generation = coordinator.reconnect();
        assert!(request.generation < generation);

        // -- Exec
        let applied = coordinator.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });

        // -- Check
        assert!(!applied);
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(coordinator.last_error(), None);

        Ok(())
    }

    #[test]
    fn test_application_apply_result_failed_records_error_and_leaves_state_unchanged() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut coordinator = Coordinator::default();
        let (workspace, _) = seed(&mut coordinator);
        let before = coordinator.state().workspace_count();
        let request = coordinator.begin_action(Action::FocusWorkspace(workspace))?;
        assert_eq!(coordinator.pending_len(), 1);

        // -- Exec
        let applied = coordinator.apply_result(ActionResult::Failed {
            action: request.id,
            generation: request.generation,
            message: Error::custom("socket closed").into(),
        });

        // -- Check
        assert!(applied);
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(
            coordinator.last_error().map(ToString::to_string).as_deref(),
            Some("socket closed")
        );
        assert_eq!(
            coordinator.last_failed_action(),
            Some(&Action::FocusWorkspace(workspace))
        );
        assert_eq!(coordinator.state().workspace_count(), before);

        Ok(())
    }

    #[test]
    fn test_application_apply_result_confirmed_clears_previous_error() -> Result<()> {
        // -- Setup & Fixtures
        let mut coordinator = Coordinator::default();
        let (workspace, _) = seed(&mut coordinator);
        let failed = coordinator.begin_action(Action::FocusWorkspace(workspace))?;
        coordinator.apply_result(ActionResult::Failed {
            action: failed.id,
            generation: failed.generation,
            message: Error::custom("transient failure").into(),
        });
        assert!(coordinator.last_error().is_some());
        let confirmed = coordinator.begin_action(Action::FocusWorkspace(workspace))?;

        // -- Exec & Check
        assert!(coordinator.apply_result(ActionResult::Completed {
            action: confirmed.id,
            generation: confirmed.generation,
        }));
        assert_eq!(coordinator.last_error(), None);

        Ok(())
    }

    #[test]
    fn test_application_begin_action_removed_window_is_rejected() -> Result<()> {
        // -- Setup & Fixtures
        let mut coordinator = Coordinator::default();
        let (_, window) = seed(&mut coordinator);
        coordinator.state_mut().remove_window(&window);

        // -- Exec
        let error = coordinator
            .begin_action(Action::ActivateWindow(window.clone()))
            .err()
            .ok_or("Should reject an action for a removed window")?;

        // -- Check
        assert_eq!(error, CommandError::Window(window.clone()));
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(
            coordinator.last_error().map(ToString::to_string).as_deref(),
            Some("unknown window window-a")
        );
        assert_eq!(
            coordinator.last_failed_action(),
            Some(&Action::ActivateWindow(window.clone()))
        );

        Ok(())
    }

    #[test]
    fn test_application_begin_action_failed_request_keeps_confirmed_workspace() -> Result<()> {
        // -- Setup & Fixtures
        let mut coordinator = Coordinator::default();
        let (workspace, _) = seed(&mut coordinator);
        coordinator.state_mut().set_active_workspace(workspace);

        // -- Exec
        let request = coordinator
            .begin_action(Action::FocusWorkspace(WorkspaceId::new(9)))
            .err()
            .ok_or("Should reject an unknown workspace")?;

        // -- Check
        assert_eq!(request, CommandError::Workspace(WorkspaceId::new(9)));
        assert_eq!(coordinator.state().active_workspace(), Some(workspace));

        Ok(())
    }

    #[test]
    fn test_application_fail_pending_resolves_pending_actions_as_failed() -> Result<()> {
        // -- Setup & Fixtures
        let mut coordinator = Coordinator::default();
        let (workspace, _) = seed(&mut coordinator);
        coordinator.begin_action(Action::FocusWorkspace(workspace))?;

        // -- Exec
        let failed = coordinator.fail_pending(Error::custom("the compositor connection ended"));

        // -- Check
        assert_eq!(failed.len(), 1);
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(
            coordinator.last_error().map(ToString::to_string).as_deref(),
            Some("the compositor connection ended")
        );
        assert_eq!(
            coordinator.last_failed_action(),
            Some(&Action::FocusWorkspace(workspace))
        );

        Ok(())
    }

    #[test]
    fn test_application_reconnect_clears_obsolete_references_and_pending_actions() -> Result<()> {
        // -- Setup & Fixtures
        let mut coordinator = Coordinator::default();
        let (workspace, window) = seed(&mut coordinator);
        assert!(coordinator.state_mut().focus_window(&window));
        let request = coordinator.begin_action(Action::FocusWorkspace(workspace))?;

        // -- Exec
        let generation = coordinator.reconnect();

        // -- Check
        assert!(request.generation < generation);
        assert_eq!(coordinator.state().output_count(), 0);
        assert_eq!(coordinator.state().workspace_count(), 0);
        assert_eq!(coordinator.state().window_count(), 0);
        assert_eq!(coordinator.state().focused_window(), None);
        assert_eq!(coordinator.pending_len(), 0);
        assert_eq!(coordinator.last_error(), None);

        let old = coordinator.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });
        assert!(!old);

        Ok(())
    }

    #[test]
    fn test_application_apply_result_not_pending_is_not_applied() -> Result<()> {
        // -- Setup & Fixtures
        let mut coordinator = Coordinator::default();
        let (workspace, _) = seed(&mut coordinator);
        let request = coordinator.begin_action(Action::FocusWorkspace(workspace))?;
        let applied = coordinator.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });
        assert!(applied);

        // -- Exec
        let replayed = coordinator.apply_result(ActionResult::Completed {
            action: request.id,
            generation: request.generation,
        });

        // -- Check
        assert!(!replayed);

        Ok(())
    }

    // -- Test Support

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
}

// endregion: --- Tests
