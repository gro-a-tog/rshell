//! Integrated live overview state.
//!
//! Pure Rust state (no GPUI, no D-Bus). Suspends capture when hidden.

use std::collections::BTreeMap;

/// State of the overview surface.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OverviewState {
    #[default]
    Hidden,
    Visible,
}

/// Confirmed overview state.
#[derive(Clone, Debug, Default)]
pub struct OverviewConfirmedState {
    state: OverviewState,
    suspended: bool,
}

impl OverviewConfirmedState {
    pub fn new() -> Self {
        Self {
            state: OverviewState::Hidden,
            suspended: false,
        }
    }

    pub fn is_visible(&self) -> bool {
        matches!(self.state, OverviewState::Visible)
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.state = if visible {
            OverviewState::Visible
        } else {
            OverviewState::Hidden
        };
        self.suspended = !visible;
    }

    #[cfg(test)]
    pub fn is_suspended(&self) -> bool {
        self.suspended
    }
}

/// User action for the overview.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverviewAction {
    Show,
    Hide,
}

/// Identifies one in-flight overview action.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct OverviewActionId(u64);

impl OverviewActionId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
}

/// Typed result of an overview action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverviewActionResult {
    Completed { action: OverviewActionId },
}

impl OverviewActionResult {
    pub fn action(&self) -> OverviewActionId {
        match self {
            Self::Completed { action } => *action,
        }
    }
}

/// Pending overview actions, separate from confirmed state.
#[derive(Debug, Default)]
struct PendingOverviewActions {
    entries: BTreeMap<OverviewActionId, OverviewAction>,
}

impl PendingOverviewActions {
    fn insert(&mut self, id: OverviewActionId, action: OverviewAction) {
        self.entries.insert(id, action);
    }

    fn remove(&mut self, id: OverviewActionId) -> Option<OverviewAction> {
        self.entries.remove(&id)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Coordinator for overview actions.
#[derive(Debug, Default)]
pub struct OverviewCoordinator {
    state: OverviewConfirmedState,
    pending: PendingOverviewActions,
    next_action_id: u64,
    last_error: Option<String>,
}

impl OverviewCoordinator {
    pub fn new() -> Self {
        Self {
            state: OverviewConfirmedState::new(),
            pending: PendingOverviewActions::default(),
            next_action_id: 1,
            last_error: None,
        }
    }

    pub fn state(&self) -> &OverviewConfirmedState {
        &self.state
    }

    #[cfg(test)]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    #[cfg(test)]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Validate and register an action as pending.
    pub fn begin_action(&mut self, action: OverviewAction) -> Result<OverviewActionId, String> {
        let id = OverviewActionId::new(self.next_action_id);
        self.next_action_id = self.next_action_id.saturating_add(1);
        self.pending.insert(id, action.clone());
        Ok(id)
    }

    /// Apply a typed result. Unknown actions or stale generations are ignored.
    pub fn apply_result(&mut self, result: OverviewActionResult) -> bool {
        if self.pending.remove(result.action()).is_none() {
            return false;
        }
        match result {
            OverviewActionResult::Completed { .. } => self.last_error = None,
        }
        true
    }

    /// Convenience: show the overview and unsuspend capture.
    pub fn show_confirmed(&mut self) -> OverviewActionId {
        let action_id = self
            .begin_action(OverviewAction::Show)
            .expect("show accepted");
        self.state.set_visible(true);
        let _ = self.apply_result(OverviewActionResult::Completed { action: action_id });
        action_id
    }

    /// Convenience: hide the overview (suspends capture) and mark success.
    pub fn hide_confirmed(&mut self) -> OverviewActionId {
        let action_id = self
            .begin_action(OverviewAction::Hide)
            .expect("hide accepted");
        self.state.set_visible(false);
        let _ = self.apply_result(OverviewActionResult::Completed { action: action_id });
        action_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_show_hide_toggles_suspend() {
        let mut state = OverviewConfirmedState::new();
        assert!(!state.is_visible());
        assert!(!state.is_suspended());
        state.set_visible(true);
        assert!(state.is_visible());
        assert!(!state.is_suspended());
        state.set_visible(false);
        assert!(!state.is_visible());
        assert!(state.is_suspended());
    }

    #[test]
    fn overview_action_lifecycle() {
        let mut coord = OverviewCoordinator::new();
        let id = coord.show_confirmed();
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
        assert!(coord.state().is_visible());
        let _ = id;
    }

    #[test]
    fn unknown_overview_result_ignored() {
        let mut coord = OverviewCoordinator::new();
        assert!(!coord.apply_result(OverviewActionResult::Completed {
            action: OverviewActionId::new(999),
        }));
        assert_eq!(coord.pending_len(), 0);
    }
}
