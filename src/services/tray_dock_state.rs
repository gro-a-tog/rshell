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
    pub icon_path: Option<std::path::PathBuf>,
    pub menu_only: bool,
    pub tooltip: Option<String>,
    pub visible: bool,
}

impl TrayEntry {
    pub fn new(identity: TrayItemIdentity) -> Self {
        Self {
            app_id: identity.bus_name,
            object_path: identity.object_path,
            title: None,
            icon_path: None,
            menu_only: false,
            tooltip: None,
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

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_tray_dock_state_register_tray_same_service_keeps_distinct_paths() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut state = TrayDockState::default();
        let first = TrayItemIdentity::new("org.kde.StatusNotifierItem-1-1", "/First");
        let second = TrayItemIdentity::new("org.kde.StatusNotifierItem-1-1", "/Second");

        // -- Exec
        state.register_tray(TrayEntry::new(first.clone()));
        state.register_tray(TrayEntry::new(second.clone()));

        // -- Check
        assert_eq!(state.trays().count(), 2);
        assert_eq!(
            state
                .tray_by_identity(&first)
                .ok_or("Should find the first tray")?
                .object_path,
            "/First"
        );
        assert_eq!(
            state
                .tray_by_identity(&second)
                .ok_or("Should find the second tray")?
                .object_path,
            "/Second"
        );

        Ok(())
    }
}

// endregion: --- Tests
