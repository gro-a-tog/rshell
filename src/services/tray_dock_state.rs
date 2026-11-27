//! Tray and dock state.
//!
#![allow(dead_code)]
//! Pure Rust state (no GPUI, no D-Bus). Tracks tray entries, dock items,
//! running-window grouping by application, and minimized state. Supports tray
//! activation (show/hide window) and advertised menus.

use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Identifies one StatusNotifierItem on the session bus.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TrayItemIdentity {
    pub bus_name: String,
    pub object_path: String,
}

impl TrayItemIdentity {
    pub fn new(bus_name: impl Into<String>, object_path: impl Into<String>) -> Self {
        Self {
            bus_name: bus_name.into(),
            object_path: object_path.into(),
        }
    }
}

/// One system-tray entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrayEntry {
    pub app_id: String,
    pub object_path: String,
    pub title: Option<String>,
    pub icon: Option<String>,
    pub icon_path: Option<std::path::PathBuf>,
    pub pixmap: Option<(u32, u32, Vec<u8>)>,
    pub menu_only: bool,
    pub tooltip: Option<String>,
    pub menu: Vec<String>,
    pub visible: bool,
}

impl TrayEntry {
    pub fn new(app_id: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            object_path: String::new(),
            title: None,
            icon: None,
            icon_path: None,
            pixmap: None,
            menu_only: false,
            tooltip: None,
            menu: Vec::new(),
            visible: true,
        }
    }

    pub fn with_identity(identity: TrayItemIdentity) -> Self {
        Self {
            app_id: identity.bus_name,
            object_path: identity.object_path,
            title: None,
            icon: None,
            icon_path: None,
            pixmap: None,
            menu_only: false,
            tooltip: None,
            menu: Vec::new(),
            visible: true,
        }
    }

    pub fn identity(&self) -> TrayItemIdentity {
        TrayItemIdentity::new(self.app_id.clone(), self.object_path.clone())
    }
}

/// One dock item, grouping windows by desktop entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DockItem {
    pub desktop_entry: String,
    pub windows: BTreeSet<String>,
    pub minimized: bool,
    pub urgent: bool,
}

impl DockItem {
    pub fn new(desktop_entry: impl Into<String>) -> Self {
        Self {
            desktop_entry: desktop_entry.into(),
            windows: BTreeSet::new(),
            minimized: false,
            urgent: false,
        }
    }
}

/// Confirmed tray/dock state.
#[derive(Clone, Debug, Default)]
pub struct TrayDockState {
    trays: BTreeMap<TrayItemIdentity, TrayEntry>,
    docks: BTreeMap<String, DockItem>,
    running: HashMap<String, BTreeSet<String>>, // app_id -> window ids
}

impl TrayDockState {
    pub fn new() -> Self {
        Self::default()
    }

    // --- Tray ---

    pub fn trays(&self) -> impl Iterator<Item = &TrayEntry> {
        self.trays.values()
    }

    pub fn tray(&self, app_id: &str) -> Option<&TrayEntry> {
        self.trays.values().find(|entry| entry.app_id == app_id)
    }

    pub fn tray_by_identity(&self, identity: &TrayItemIdentity) -> Option<&TrayEntry> {
        self.trays.get(identity)
    }

    pub fn register_tray(&mut self, entry: TrayEntry) {
        let identity = entry.identity();
        self.trays.insert(identity, entry);
    }

    pub fn unregister_tray(&mut self, app_id: &str) -> Option<TrayEntry> {
        let identity = self
            .trays
            .keys()
            .find(|identity| identity.bus_name == app_id)
            .cloned()?;
        self.trays.remove(&identity)
    }

    pub fn set_tray_visible(&mut self, app_id: &str, visible: bool) -> bool {
        let Some(identity) = self
            .trays
            .keys()
            .find(|identity| identity.bus_name == app_id)
            .cloned()
        else {
            return false;
        };
        if let Some(entry) = self.trays.get_mut(&identity) {
            entry.visible = visible;
            true
        } else {
            false
        }
    }

    /// Remove every tray entry. Used when a refresh finds no item.
    pub fn clear_trays(&mut self) {
        self.trays.clear();
    }

    pub fn set_tray_menu(&mut self, app_id: &str, menu: Vec<String>) -> bool {
        let Some(identity) = self
            .trays
            .keys()
            .find(|identity| identity.bus_name == app_id)
            .cloned()
        else {
            return false;
        };
        if let Some(entry) = self.trays.get_mut(&identity) {
            entry.menu = menu;
            true
        } else {
            false
        }
    }

    // --- Dock ---

    pub fn docks(&self) -> impl Iterator<Item = &DockItem> {
        self.docks.values()
    }

    pub fn dock(&self, desktop_entry: &str) -> Option<&DockItem> {
        self.docks.get(desktop_entry)
    }

    pub fn register_dock(&mut self, item: DockItem) {
        let de = item.desktop_entry.clone();
        self.docks.insert(de, item);
    }

    pub fn add_window_to_dock(&mut self, desktop_entry: &str, window: impl Into<String>) {
        self.docks
            .entry(desktop_entry.to_owned())
            .or_insert_with(|| DockItem::new(desktop_entry))
            .windows
            .insert(window.into());
    }

    pub fn remove_window_from_dock(&mut self, desktop_entry: &str, window: &str) {
        if let Some(item) = self.docks.get_mut(desktop_entry) {
            item.windows.remove(window);
            if item.windows.is_empty() {
                // keep entry (zero windows is valid: entry with no open window)
            }
        }
    }

    pub fn set_dock_minimized(&mut self, desktop_entry: &str, minimized: bool) -> bool {
        if let Some(item) = self.docks.get_mut(desktop_entry) {
            item.minimized = minimized;
            true
        } else {
            false
        }
    }

    pub fn set_dock_urgent(&mut self, desktop_entry: &str, urgent: bool) -> bool {
        if let Some(item) = self.docks.get_mut(desktop_entry) {
            item.urgent = urgent;
            true
        } else {
            false
        }
    }

    // --- Running window grouping ---

    pub fn running_windows(&self, app_id: &str) -> Option<&BTreeSet<String>> {
        self.running.get(app_id)
    }

    pub fn add_running_window(&mut self, app_id: String, window: String) {
        self.running.entry(app_id).or_default().insert(window);
    }

    pub fn remove_running_window(&mut self, app_id: &str, window: &str) {
        if let Some(windows) = self.running.get_mut(app_id) {
            windows.remove(window);
            if windows.is_empty() {
                self.running.remove(app_id);
            }
        }
    }

    pub fn app_ids(&self) -> impl Iterator<Item = &String> {
        self.running.keys()
    }
}

/// User action for tray/dock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TrayDockAction {
    ActivateTray(String),
    ActivateDock(String),
    MinimizeWindow(String, String), // desktop_entry, window
    RestoreWindow(String, String),
}

/// Identifies one in-flight tray/dock action.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TrayDockActionId(u64);

impl TrayDockActionId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

/// Typed result of a tray/dock action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TrayDockActionResult {
    Completed {
        action: TrayDockActionId,
    },
    Failed {
        action: TrayDockActionId,
        message: String,
    },
}

impl TrayDockActionResult {
    pub fn action(&self) -> TrayDockActionId {
        match self {
            Self::Completed { action } | Self::Failed { action, .. } => *action,
        }
    }
}

/// Pending tray/dock actions, separate from confirmed state.
#[derive(Debug, Default)]
struct PendingTrayDockActions {
    entries: BTreeMap<TrayDockActionId, TrayDockAction>,
}

impl PendingTrayDockActions {
    fn insert(&mut self, id: TrayDockActionId, action: TrayDockAction) {
        self.entries.insert(id, action);
    }

    fn remove(&mut self, id: TrayDockActionId) -> Option<TrayDockAction> {
        self.entries.remove(&id)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Coordinator for tray/dock actions.
#[derive(Debug, Default)]
pub struct TrayDockCoordinator {
    state: TrayDockState,
    pending: PendingTrayDockActions,
    next_action_id: u64,
    last_error: Option<String>,
}

impl TrayDockCoordinator {
    pub fn new() -> Self {
        Self {
            state: TrayDockState::new(),
            pending: PendingTrayDockActions::default(),
            next_action_id: 1,
            last_error: None,
        }
    }

    pub fn state(&self) -> &TrayDockState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut TrayDockState {
        &mut self.state
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Validate and register an action as pending.
    pub fn begin_action(&mut self, action: TrayDockAction) -> Result<TrayDockActionId, String> {
        let id = TrayDockActionId::new(self.next_action_id);
        self.next_action_id = self.next_action_id.saturating_add(1);
        self.pending.insert(id, action.clone());
        Ok(id)
    }

    /// Apply a typed result. Unknown actions or stale generations are ignored.
    pub fn apply_result(&mut self, result: TrayDockActionResult) -> bool {
        if self.pending.remove(result.action()).is_none() {
            return false;
        }
        match result {
            TrayDockActionResult::Completed { .. } => self.last_error = None,
            TrayDockActionResult::Failed { message, .. } => self.last_error = Some(message),
        }
        true
    }

    /// Drop all pending actions and the last error (called on reconnect).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.last_error = None;
    }

    /// Convenience: activate a tray entry (toggle its window).
    pub fn activate_tray_confirmed(&mut self, app_id: String) -> TrayDockActionId {
        let action_id = self
            .begin_action(TrayDockAction::ActivateTray(app_id.clone()))
            .expect("activate tray accepted");
        self.state.register_tray(TrayEntry::new(app_id.clone()));
        let _ = self.apply_result(TrayDockActionResult::Completed { action: action_id });
        action_id
    }

    /// Convenience: minimize a dock window and mark success.
    pub fn minimize_window_confirmed(
        &mut self,
        desktop_entry: String,
        window: String,
    ) -> TrayDockActionId {
        let action_id = self
            .begin_action(TrayDockAction::MinimizeWindow(
                desktop_entry.clone(),
                window.clone(),
            ))
            .expect("minimize accepted");
        self.state
            .add_window_to_dock(&desktop_entry, window.clone());
        self.state.set_dock_minimized(&desktop_entry, true);
        let _ = self.apply_result(TrayDockActionResult::Completed { action: action_id });
        action_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_entry_lifecycle() {
        let mut state = TrayDockState::new();
        state.register_tray(TrayEntry::new("nm-applet"));
        assert!(state.tray("nm-applet").is_some());
        state.set_tray_visible("nm-applet", false);
        assert!(!state.tray("nm-applet").unwrap().visible);
        state.set_tray_menu("nm-applet", vec!["VPN".to_owned(), "Exit".to_owned()]);
        assert_eq!(state.tray("nm-applet").unwrap().menu.len(), 2);
        assert!(state.unregister_tray("nm-applet").is_some());
        assert!(state.tray("nm-applet").is_none());
    }

    #[test]
    fn tray_entries_with_the_same_service_keep_distinct_paths() {
        let mut state = TrayDockState::new();
        let first = TrayItemIdentity::new("org.kde.StatusNotifierItem-1-1", "/First");
        let second = TrayItemIdentity::new("org.kde.StatusNotifierItem-1-1", "/Second");
        state.register_tray(TrayEntry::with_identity(first.clone()));
        state.register_tray(TrayEntry::with_identity(second.clone()));

        assert_eq!(state.trays().count(), 2);
        assert_eq!(
            state.tray_by_identity(&first).unwrap().object_path,
            "/First"
        );
        assert_eq!(
            state.tray_by_identity(&second).unwrap().object_path,
            "/Second"
        );
    }

    #[test]
    fn dock_groups_windows_by_desktop_entry() {
        let mut state = TrayDockState::new();
        state.add_window_to_dock("org.kde.kate", "kate-1");
        state.add_window_to_dock("org.kde.kate", "kate-2");
        let item = state.dock("org.kde.kate").unwrap();
        assert_eq!(item.windows.len(), 2);
        state.remove_window_from_dock("org.kde.kate", "kate-1");
        assert_eq!(state.dock("org.kde.kate").unwrap().windows.len(), 1);
    }

    #[test]
    fn dock_minimized_and_urgent() {
        let mut state = TrayDockState::new();
        state.register_dock(DockItem::new("org.mozilla.firefox"));
        assert!(state.set_dock_urgent("org.mozilla.firefox", true));
        assert!(state.dock("org.mozilla.firefox").unwrap().urgent);
        assert!(state.set_dock_minimized("org.mozilla.firefox", true));
        assert!(state.dock("org.mozilla.firefox").unwrap().minimized);
    }

    #[test]
    fn running_window_grouping() {
        let mut state = TrayDockState::new();
        state.add_running_window("org.kde.kate".to_owned(), "kate-1".to_owned());
        state.add_running_window("org.kde.kate".to_owned(), "kate-2".to_owned());
        let windows = state.running_windows("org.kde.kate").unwrap();
        assert_eq!(windows.len(), 2);
        state.remove_running_window("org.kde.kate", "kate-1");
        assert_eq!(state.running_windows("org.kde.kate").unwrap().len(), 1);
        state.remove_running_window("org.kde.kate", "kate-2");
        assert!(state.running_windows("org.kde.kate").is_none());
    }

    #[test]
    fn tray_dock_action_lifecycle() {
        let mut coord = TrayDockCoordinator::new();
        let id = coord
            .begin_action(TrayDockAction::ActivateTray("nm-applet".to_owned()))
            .expect("accepted");
        assert_eq!(coord.pending_len(), 1);
        assert!(coord.apply_result(TrayDockActionResult::Completed { action: id }));
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }

    #[test]
    fn failed_tray_dock_records_error() {
        let mut coord = TrayDockCoordinator::new();
        let id = coord
            .begin_action(TrayDockAction::MinimizeWindow(
                "x".to_owned(),
                "y".to_owned(),
            ))
            .expect("accepted");
        assert!(coord.apply_result(TrayDockActionResult::Failed {
            action: id,
            message: "not found".to_owned(),
        }));
        assert_eq!(coord.last_error(), Some("not found"));
    }

    #[test]
    fn unknown_tray_dock_result_ignored() {
        let mut coord = TrayDockCoordinator::new();
        assert!(!coord.apply_result(TrayDockActionResult::Completed {
            action: TrayDockActionId::new(999),
        }));
        assert_eq!(coord.pending_len(), 0);
    }

    #[test]
    fn reset_clears_tray_dock_pending() {
        let mut coord = TrayDockCoordinator::new();
        let _ = coord.begin_action(TrayDockAction::RestoreWindow(
            "x".to_owned(),
            "y".to_owned(),
        ));
        coord.last_error = Some("stale".to_owned());
        coord.reset();
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }
}
