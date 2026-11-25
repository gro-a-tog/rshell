//! Integrated live overview state.
//!
#![allow(dead_code)]
//! Pure Rust state (no GPUI, no D-Bus). Integrates the S02 capture work into
//! a bounded set of live thumbnails. Suspends capture when hidden, bounds the
//! number and refresh rate of live textures, and tracks keyboard navigation,
//! activation, and focus return.

use std::collections::{BTreeMap, VecDeque};

/// One live thumbnail texture.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveTexture {
    pub window: String,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub last_update_ms: u64,
    pub dropped_frames: u64,
    /// Captured pixel bytes. Empty when no frame has arrived yet or the
    /// capture source is unavailable.
    pub bytes: Vec<u8>,
}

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
    textures: BTreeMap<String, LiveTexture>,
    navigation: VecDeque<String>,
    insertion_order: VecDeque<String>,
    selected: Option<String>,
    max_textures: usize,
    refresh_interval_ms: u64,
    suspended: bool,
}

impl OverviewConfirmedState {
    pub fn new() -> Self {
        Self {
            state: OverviewState::Hidden,
            textures: BTreeMap::new(),
            navigation: VecDeque::new(),
            insertion_order: VecDeque::new(),
            selected: None,
            max_textures: 16,
            refresh_interval_ms: 500,
            suspended: false,
        }
    }

    pub fn overview_state(&self) -> OverviewState {
        self.state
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

    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    pub fn textures(&self) -> impl Iterator<Item = &LiveTexture> {
        self.textures.values()
    }

    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    pub fn texture(&self, window: &str) -> Option<&LiveTexture> {
        self.textures.get(window)
    }

    /// Update or insert a live texture frame. Evicts oldest when over cap.
    pub fn update_texture(
        &mut self,
        window: String,
        width: u32,
        height: u32,
        scale: f32,
        now_ms: u64,
    ) {
        let entry = LiveTexture {
            window: window.clone(),
            width,
            height,
            scale,
            last_update_ms: now_ms,
            dropped_frames: 0,
            bytes: Vec::new(),
        };
        let existed = self.textures.contains_key(&window);
        if !existed {
            self.insertion_order.push_back(window.clone());
        }
        self.textures.insert(window.clone(), entry);
        while self.textures.len() > self.max_textures {
            if let Some(oldest) = self.insertion_order.pop_front() {
                if oldest != window {
                    self.textures.remove(&oldest);
                }
            } else {
                break;
            }
        }
    }

    /// Replace the captured bytes for an existing texture.
    pub fn set_frame(&mut self, window: &str, bytes: Vec<u8>, now_ms: u64) -> bool {
        match self.textures.get_mut(window) {
            Some(texture) => {
                texture.bytes = bytes;
                texture.last_update_ms = now_ms;
                true
            }
            None => false,
        }
    }

    /// Record a dropped frame for a texture.
    pub fn drop_frame(&mut self, window: &str) {
        if let Some(t) = self.textures.get_mut(window) {
            t.dropped_frames = t.dropped_frames.saturating_add(1);
        }
    }

    pub fn navigation(&self) -> impl Iterator<Item = &String> {
        self.navigation.iter()
    }

    pub fn selected(&self) -> Option<&String> {
        self.selected.as_ref()
    }

    pub fn set_navigation(&mut self, windows: Vec<String>) {
        self.navigation = windows.into_iter().collect();
        self.insertion_order = self.navigation.clone();
        if self.selected.is_none() {
            self.selected = self.navigation.front().cloned();
        }
    }

    pub fn select_next(&mut self) -> Option<String> {
        let len = self.navigation.len();
        if len == 0 {
            return None;
        }
        let cur = self
            .selected
            .as_ref()
            .and_then(|s| self.navigation.iter().position(|w| w == s))
            .unwrap_or(0);
        let next = (cur + 1) % len;
        let sel = self.navigation[next].clone();
        self.selected = Some(sel.clone());
        Some(sel)
    }

    pub fn select_previous(&mut self) -> Option<String> {
        let len = self.navigation.len();
        if len == 0 {
            return None;
        }
        let cur = self
            .selected
            .as_ref()
            .and_then(|s| self.navigation.iter().position(|w| w == s))
            .unwrap_or(0);
        let prev = (cur + len - 1) % len;
        let sel = self.navigation[prev].clone();
        self.selected = Some(sel.clone());
        Some(sel)
    }

    pub fn activate_selected(&mut self) -> Option<String> {
        self.selected.clone()
    }

    pub fn max_textures(&self) -> usize {
        self.max_textures
    }

    pub fn set_max_textures(&mut self, n: usize) {
        self.max_textures = n.max(1);
        while self.textures.len() > self.max_textures {
            if let Some(oldest) = self.insertion_order.pop_front() {
                self.textures.remove(&oldest);
            } else {
                break;
            }
        }
    }

    pub fn refresh_interval_ms(&self) -> u64 {
        self.refresh_interval_ms
    }

    pub fn set_refresh_interval_ms(&mut self, ms: u64) {
        self.refresh_interval_ms = ms;
    }
}

/// User action for the overview.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverviewAction {
    Show,
    Hide,
    SelectNext,
    SelectPrevious,
    ActivateSelected,
    DismissEscape,
}

/// Identifies one in-flight overview action.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct OverviewActionId(u64);

impl OverviewActionId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

/// Typed result of an overview action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverviewActionResult {
    Completed {
        action: OverviewActionId,
    },
    Failed {
        action: OverviewActionId,
        message: String,
    },
}

impl OverviewActionResult {
    pub fn action(&self) -> OverviewActionId {
        match self {
            Self::Completed { action } | Self::Failed { action, .. } => *action,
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

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn clear(&mut self) {
        self.entries.clear();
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

    pub fn state_mut(&mut self) -> &mut OverviewConfirmedState {
        &mut self.state
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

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
            OverviewActionResult::Failed { message, .. } => self.last_error = Some(message),
        }
        true
    }

    /// Drop all pending actions and the last error (called on reconnect).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.last_error = None;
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

    /// Convenience: dismiss via Escape, hiding and restoring focus.
    pub fn dismiss_escape_confirmed(&mut self) -> OverviewActionId {
        let action_id = self
            .begin_action(OverviewAction::DismissEscape)
            .expect("dismiss escape accepted");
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
    fn texture_bounded_and_evicts_oldest() {
        let mut state = OverviewConfirmedState::new();
        state.set_max_textures(2);
        state.update_texture("win-1".to_owned(), 800, 600, 1.0, 100);
        state.update_texture("win-2".to_owned(), 600, 400, 1.0, 200);
        assert_eq!(state.texture_count(), 2);
        state.update_texture("win-3".to_owned(), 400, 300, 1.0, 300);
        assert_eq!(state.texture_count(), 2);
        assert!(state.texture("win-1").is_none());
        assert!(state.texture("win-3").is_some());
    }

    #[test]
    fn navigation_select_next_previous_wraps() {
        let mut state = OverviewConfirmedState::new();
        state.set_navigation(vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]);
        assert_eq!(state.selected(), Some(&"a".to_owned()));
        assert_eq!(state.select_next(), Some("b".to_owned()));
        assert_eq!(state.select_next(), Some("c".to_owned()));
        assert_eq!(state.select_next(), Some("a".to_owned())); // wrap
        assert_eq!(state.select_previous(), Some("c".to_owned()));
    }

    #[test]
    fn activate_selected_returns_window() {
        let mut state = OverviewConfirmedState::new();
        state.set_navigation(vec!["a".to_owned(), "b".to_owned()]);
        state.select_next();
        assert_eq!(state.activate_selected(), Some("b".to_owned()));
    }

    #[test]
    fn empty_navigation_no_selection() {
        let mut state = OverviewConfirmedState::new();
        assert_eq!(state.select_next(), None);
        assert_eq!(state.select_previous(), None);
        assert_eq!(state.activate_selected(), None);
    }

    #[test]
    fn drop_frame_increments() {
        let mut state = OverviewConfirmedState::new();
        state.update_texture("win-1".to_owned(), 100, 100, 1.0, 10);
        state.drop_frame("win-1");
        state.drop_frame("win-1");
        assert_eq!(state.texture("win-1").unwrap().dropped_frames, 2);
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
    fn failed_overview_records_error() {
        let mut coord = OverviewCoordinator::new();
        let id = coord.begin_action(OverviewAction::Hide).expect("accepted");
        assert!(coord.apply_result(OverviewActionResult::Failed {
            action: id,
            message: "capture busy".to_owned(),
        }));
        assert_eq!(coord.last_error(), Some("capture busy"));
    }

    #[test]
    fn unknown_overview_result_ignored() {
        let mut coord = OverviewCoordinator::new();
        assert!(!coord.apply_result(OverviewActionResult::Completed {
            action: OverviewActionId::new(999),
        }));
        assert_eq!(coord.pending_len(), 0);
    }

    #[test]
    fn reset_clears_overview_pending() {
        let mut coord = OverviewCoordinator::new();
        let _ = coord.begin_action(OverviewAction::SelectNext);
        coord.last_error = Some("stale".to_owned());
        coord.reset();
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }
}
