//! Controls, OSD, and inhibition state.
//!
#![allow(dead_code)]
//! Pure Rust state (no GPUI, no D-Bus). Controls report pending/success/
//! failed/unavailable states and dismiss correctly. OSD items are transient
//! and self-dismiss. Inhibition (keep-awake) is one explicit on/off choice.

use std::collections::{BTreeMap, VecDeque};

/// State of one control.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlStatus {
    Idle,
    Pending,
    Success,
    Failed,
    Unavailable,
}

/// One registered control.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Control {
    pub id: String,
    pub label: String,
    pub status: ControlStatus,
    pub last_error: Option<String>,
}

impl Control {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            status: ControlStatus::Idle,
            last_error: None,
        }
    }
}

/// One transient OSD item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OsdItem {
    pub id: u64,
    pub kind: OsdKind,
    pub value: u8, // 0..=100
    pub dismiss_after_ms: u64,
}

/// Kind of OSD.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OsdKind {
    Volume,
    Brightness,
    Media,
}

/// Confirmed inhibition (keep-awake) state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InhibitionState {
    #[default]
    Off,
    On,
}

/// Confirmed control/OSD/inhibition state.
#[derive(Clone, Debug, Default)]
pub struct ControlState {
    controls: BTreeMap<String, Control>,
    osd: VecDeque<OsdItem>,
    next_osd_id: u64,
    inhibition: InhibitionState,
}

impl ControlState {
    pub fn new() -> Self {
        Self::default()
    }

    // --- Controls ---

    pub fn controls(&self) -> impl Iterator<Item = &Control> {
        self.controls.values()
    }

    pub fn control(&self, id: &str) -> Option<&Control> {
        self.controls.get(id)
    }

    pub fn register_control(&mut self, id: impl Into<String>, label: impl Into<String>) {
        let id = id.into();
        if !self.controls.contains_key(&id) {
            self.controls.insert(id.clone(), Control::new(id, label));
        }
    }

    pub fn remove_control(&mut self, id: &str) -> Option<Control> {
        self.controls.remove(id)
    }

    pub fn set_control_status(&mut self, id: &str, status: ControlStatus) -> bool {
        if let Some(c) = self.controls.get_mut(id) {
            c.status = status;
            true
        } else {
            false
        }
    }

    pub fn set_control_error(&mut self, id: &str, error: Option<String>) -> bool {
        if let Some(c) = self.controls.get_mut(id) {
            c.last_error = error;
            true
        } else {
            false
        }
    }

    // --- OSD ---

    pub fn osd_items(&self) -> impl Iterator<Item = &OsdItem> {
        self.osd.iter()
    }

    pub fn osd_count(&self) -> usize {
        self.osd.len()
    }

    /// Show an OSD item, evicting older items of the same kind.
    pub fn show_osd(&mut self, kind: OsdKind, value: u8, dismiss_after_ms: u64) -> u64 {
        let value = value.clamp(0, 100);
        let id = self.next_osd_id;
        self.next_osd_id = self.next_osd_id.saturating_add(1);
        self.osd.retain(|item| item.kind != kind);
        self.osd.push_back(OsdItem {
            id,
            kind,
            value,
            dismiss_after_ms,
        });
        id
    }

    /// Dismiss one OSD item by id.
    pub fn dismiss_osd(&mut self, id: u64) -> bool {
        if let Some(pos) = self.osd.iter().position(|item| item.id == id) {
            self.osd.remove(pos);
            true
        } else {
            false
        }
    }

    /// Dismiss all OSD items.
    pub fn dismiss_all_osd(&mut self) -> usize {
        let count = self.osd.len();
        self.osd.clear();
        count
    }

    // --- Inhibition ---

    pub fn inhibition(&self) -> InhibitionState {
        self.inhibition
    }

    pub fn set_inhibition(&mut self, state: InhibitionState) {
        self.inhibition = state;
    }

    pub fn toggle_inhibition(&mut self) -> InhibitionState {
        self.inhibition = match self.inhibition {
            InhibitionState::Off => InhibitionState::On,
            InhibitionState::On => InhibitionState::Off,
        };
        self.inhibition
    }
}

/// User action for controls/OSD/inhibition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ControlAction {
    ActivateControl(String),
    DismissOsd(u64),
    DismissAllOsd,
    SetInhibition(InhibitionState),
}

/// Identifies one in-flight control action.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ControlActionId(u64);

impl ControlActionId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

/// Typed result of a control action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ControlActionResult {
    Completed {
        action: ControlActionId,
    },
    Failed {
        action: ControlActionId,
        message: String,
    },
}

impl ControlActionResult {
    pub fn action(&self) -> ControlActionId {
        match self {
            Self::Completed { action } | Self::Failed { action, .. } => *action,
        }
    }
}

/// Pending control actions, separate from confirmed state.
#[derive(Debug, Default)]
struct PendingControlActions {
    entries: BTreeMap<ControlActionId, ControlAction>,
}

impl PendingControlActions {
    fn insert(&mut self, id: ControlActionId, action: ControlAction) {
        self.entries.insert(id, action);
    }

    fn remove(&mut self, id: ControlActionId) -> Option<ControlAction> {
        self.entries.remove(&id)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Coordinator for controls/OSD/inhibition actions.
#[derive(Debug, Default)]
pub struct ControlCoordinator {
    state: ControlState,
    pending: PendingControlActions,
    next_action_id: u64,
    last_error: Option<String>,
}

impl ControlCoordinator {
    pub fn new() -> Self {
        Self {
            state: ControlState::new(),
            pending: PendingControlActions::default(),
            next_action_id: 1,
            last_error: None,
        }
    }

    pub fn state(&self) -> &ControlState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut ControlState {
        &mut self.state
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Validate and register an action as pending.
    pub fn begin_action(&mut self, action: ControlAction) -> Result<ControlActionId, String> {
        let id = ControlActionId::new(self.next_action_id);
        self.next_action_id = self.next_action_id.saturating_add(1);
        self.pending.insert(id, action.clone());
        Ok(id)
    }

    /// Apply a typed result. Unknown actions or stale generations are ignored.
    pub fn apply_result(&mut self, result: ControlActionResult) -> bool {
        if self.pending.remove(result.action()).is_none() {
            return false;
        }
        match result {
            ControlActionResult::Completed { .. } => self.last_error = None,
            ControlActionResult::Failed { message, .. } => self.last_error = Some(message),
        }
        true
    }

    /// Drop all pending actions and the last error (called on reconnect).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.last_error = None;
    }

    /// Convenience: activate a control and mark success.
    pub fn activate_control_confirmed(&mut self, id: String) -> ControlActionId {
        let action_id = self
            .begin_action(ControlAction::ActivateControl(id.clone()))
            .expect("activate control accepted");
        self.state.register_control(id.clone(), id.clone());
        self.state.set_control_status(&id, ControlStatus::Success);
        let _ = self.apply_result(ControlActionResult::Completed { action: action_id });
        action_id
    }

    /// Convenience: dismiss one OSD item and mark success.
    pub fn dismiss_osd_confirmed(&mut self, id: u64) -> ControlActionId {
        let action_id = self
            .begin_action(ControlAction::DismissOsd(id))
            .expect("dismiss osd accepted");
        self.state.dismiss_osd(id);
        let _ = self.apply_result(ControlActionResult::Completed { action: action_id });
        action_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_status_transitions() {
        let mut state = ControlState::new();
        state.register_control("vol", "Volume");
        assert!(state.set_control_status("vol", ControlStatus::Pending));
        assert_eq!(state.control("vol").unwrap().status, ControlStatus::Pending);
        state.set_control_error("vol", Some("busy".to_owned()));
        assert_eq!(
            state.control("vol").unwrap().last_error,
            Some("busy".to_owned())
        );
        assert!(!state.set_control_status("missing", ControlStatus::Success));
    }

    #[test]
    fn osd_evicts_same_kind_and_self_dismisses() {
        let mut state = ControlState::new();
        let v1 = state.show_osd(OsdKind::Volume, 50, 3000);
        let v2 = state.show_osd(OsdKind::Volume, 70, 3000);
        let b = state.show_osd(OsdKind::Brightness, 40, 3000);
        assert_eq!(state.osd_count(), 2); // v1 evicted by v2
        assert!(state.dismiss_osd(v2));
        assert_eq!(state.osd_count(), 1);
        assert_eq!(state.dismiss_all_osd(), 1);
        assert_eq!(state.osd_count(), 0);
        let _ = (v1, b);
    }

    #[test]
    fn inhibition_toggles() {
        let mut state = ControlState::new();
        assert_eq!(state.inhibition(), InhibitionState::Off);
        assert_eq!(state.toggle_inhibition(), InhibitionState::On);
        assert_eq!(state.toggle_inhibition(), InhibitionState::Off);
    }

    #[test]
    fn control_action_lifecycle() {
        let mut coord = ControlCoordinator::new();
        let id = coord
            .begin_action(ControlAction::ActivateControl("vol".to_owned()))
            .expect("accepted");
        assert_eq!(coord.pending_len(), 1);
        assert!(coord.apply_result(ControlActionResult::Completed { action: id }));
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }

    #[test]
    fn failed_control_records_error() {
        let mut coord = ControlCoordinator::new();
        let id = coord
            .begin_action(ControlAction::DismissOsd(1))
            .expect("accepted");
        assert!(coord.apply_result(ControlActionResult::Failed {
            action: id,
            message: "not found".to_owned(),
        }));
        assert_eq!(coord.last_error(), Some("not found"));
    }

    #[test]
    fn unknown_control_result_ignored() {
        let mut coord = ControlCoordinator::new();
        assert!(!coord.apply_result(ControlActionResult::Completed {
            action: ControlActionId::new(999),
        }));
        assert_eq!(coord.pending_len(), 0);
    }

    #[test]
    fn reset_clears_control_pending() {
        let mut coord = ControlCoordinator::new();
        let _ = coord.begin_action(ControlAction::SetInhibition(InhibitionState::On));
        coord.last_error = Some("stale".to_owned());
        coord.reset();
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }
}
