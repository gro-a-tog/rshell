//! Tray and dock state.
//!
//! Pure Rust state (no GPUI, no D-Bus). Tracks tray entries.

use std::collections::BTreeMap;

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
    pub menu_only: bool,
    pub tooltip: Option<String>,
    pub menu: Vec<String>,
    pub visible: bool,
}

impl TrayEntry {
    pub fn with_identity(identity: TrayItemIdentity) -> Self {
        Self {
            app_id: identity.bus_name,
            object_path: identity.object_path,
            title: None,
            icon: None,
            icon_path: None,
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

/// Confirmed tray/dock state.
#[derive(Clone, Debug, Default)]
pub struct TrayDockState {
    trays: BTreeMap<TrayItemIdentity, TrayEntry>,
}

impl TrayDockState {
    pub fn new() -> Self {
        Self::default()
    }

    // --- Tray ---

    pub fn trays(&self) -> impl Iterator<Item = &TrayEntry> {
        self.trays.values()
    }

    #[cfg(test)]
    pub fn tray_by_identity(&self, identity: &TrayItemIdentity) -> Option<&TrayEntry> {
        self.trays.get(identity)
    }

    pub fn register_tray(&mut self, entry: TrayEntry) {
        let identity = entry.identity();
        self.trays.insert(identity, entry);
    }

    /// Remove every tray entry. Used when a refresh finds no item.
    pub fn clear_trays(&mut self) {
        self.trays.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
