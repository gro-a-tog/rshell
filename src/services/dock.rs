//! Dock model.
//!
//! The dock groups the running compositor windows by application. Each group
//! knows its desktop entry, so a click can either activate a running window or
//! start the application again.

use std::collections::BTreeMap;

use crate::domain::WindowId;
use crate::services::app_launcher::AppCatalog;

/// One running window in the dock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DockWindow {
    pub address: String,
}

/// One dock application.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DockApp {
    /// The desktop entry id when the class maps to an entry. Otherwise the
    /// window class.
    pub key: String,

    /// The shown name. It is the entry name or the window class.
    pub name: String,

    /// The desktop entry id, when one is known.
    pub desktop_entry: Option<String>,

    /// The running windows of this application.
    pub windows: Vec<DockWindow>,
}

impl DockApp {
    /// Whether the application has a running window.
    pub fn is_running(&self) -> bool {
        !self.windows.is_empty()
    }

    /// The window to activate: the focused window when it belongs to this
    /// application, otherwise its first window.
    pub fn preferred_window(&self, focused: Option<&WindowId>) -> Option<&DockWindow> {
        self.windows
            .iter()
            .find(|window| focused.is_some_and(|id| id.as_str() == window.address))
            .or_else(|| self.windows.first())
    }

    /// The number of running windows.
    #[cfg(test)]
    pub fn window_count(&self) -> usize {
        self.windows.len()
    }
}

/// One window reported by the compositor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompositorWindow {
    /// The window class that the compositor reports.
    pub class: String,

    /// The compositor window address.
    pub address: String,
}

/// Group running windows by application.
///
/// Windows without a class are skipped, because a window without a class
/// cannot be grouped or launched.
pub fn build_dock(
    windows: &[CompositorWindow],
    catalog: &AppCatalog,
    pins: &[String],
) -> Vec<DockApp> {
    let mut apps: BTreeMap<String, DockApp> = BTreeMap::new();
    for window in windows {
        if window.class.is_empty() {
            continue;
        }
        let entry = catalog.entry_for_class(&window.class);
        let key = entry
            .map(|entry| entry.id.clone())
            .unwrap_or_else(|| window.class.clone());
        let name = catalog.display_name_for_class(&window.class);
        let desktop_entry = entry.map(|entry| entry.id.clone());
        let app = apps.entry(key.clone()).or_insert_with(|| DockApp {
            key,
            name,
            desktop_entry,
            windows: Vec::new(),
        });
        if !app
            .windows
            .iter()
            .any(|existing| existing.address == window.address)
        {
            app.windows.push(DockWindow {
                address: window.address.clone(),
            });
        }
    }
    let mut ordered = Vec::new();
    for id in pins {
        if let Some(app) = apps.remove(id) {
            ordered.push(app);
        } else if let Some(entry) = catalog
            .get(id)
            .filter(|entry| !entry.hidden && !entry.exec.is_empty())
        {
            ordered.push(DockApp {
                key: id.clone(),
                name: entry.name.clone(),
                desktop_entry: Some(id.clone()),
                windows: Vec::new(),
            });
        }
    }
    ordered.extend(apps.into_values());
    ordered
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::desktop_entry::DesktopEntry;

    #[test]
    fn test_services_dock_build_dock_favorites_keep_order_and_share_tiles_with_windows()
    -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::from_entries([
            entry("firefox", "Firefox", Some("firefox")),
            entry("editor", "Editor", None),
        ]);

        // -- Exec
        let dock = build_dock(
            &[window("firefox", "0x1"), window("other", "0x2")],
            &catalog,
            &[
                "editor".to_owned(),
                "missing".to_owned(),
                "firefox".to_owned(),
            ],
        );

        // -- Check
        assert_eq!(
            dock.iter().map(|app| app.key.as_str()).collect::<Vec<_>>(),
            ["editor", "firefox", "other"]
        );
        assert!(!dock[0].is_running());
        assert_eq!(dock[0].desktop_entry.as_deref(), Some("editor"));
        assert_eq!(dock[1].window_count(), 1);

        Ok(())
    }

    #[test]
    fn test_services_dock_build_dock_groups_windows_of_one_app() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", Some("firefox"))]);

        // -- Exec
        let dock = build_dock(
            &[
                window("firefox", "0x1"),
                window("firefox", "0x2"),
                window("code", "0x3"),
            ],
            &catalog,
            &[],
        );

        // -- Check
        assert_eq!(dock.len(), 2);
        let firefox = dock
            .iter()
            .find(|app| app.key == "firefox")
            .ok_or("Should have the firefox dock app")?;
        assert_eq!(firefox.key, "firefox");
        assert_eq!(firefox.name, "Firefox");
        assert_eq!(firefox.window_count(), 2);
        assert!(firefox.is_running());
        assert_eq!(firefox.desktop_entry.as_deref(), Some("firefox"));

        let code = dock
            .iter()
            .find(|app| app.key == "code")
            .ok_or("Should have the code dock app")?;
        assert_eq!(code.key, "code");
        assert_eq!(code.name, "Code");
        assert_eq!(code.desktop_entry, None);

        Ok(())
    }

    #[test]
    fn test_services_dock_build_dock_skips_window_without_class() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::default();

        // -- Exec
        let dock = build_dock(&[window("", "0x1")], &catalog, &[]);

        // -- Check
        assert!(dock.is_empty());

        Ok(())
    }

    #[test]
    fn test_services_dock_build_dock_same_address_is_not_counted_twice() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::default();

        // -- Exec
        let dock = build_dock(&[window("app", "0x1"), window("app", "0x1")], &catalog, &[]);

        // -- Check
        assert_eq!(dock.len(), 1);
        assert_eq!(dock[0].window_count(), 1);

        Ok(())
    }

    #[test]
    fn test_services_dock_build_dock_empty_window_list_has_no_apps() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::default();

        // -- Exec & Check
        assert!(build_dock(&[], &catalog, &[]).is_empty());

        Ok(())
    }

    // -- Test Support

    fn entry(id: &str, name: &str, class: Option<&str>) -> DesktopEntry {
        DesktopEntry {
            id: id.to_owned(),
            name: name.to_owned(),
            exec: format!("/usr/bin/{id}"),
            icon: None,
            icon_path: None,
            desktop_file: None,
            terminal: false,
            no_display: false,
            hidden: false,
            startup_wm_class: class.map(str::to_owned),
            keywords: Vec::new(),
            only_show_in: Vec::new(),
            not_show_in: Vec::new(),
            try_exec: None,
            try_exec_missing: false,
        }
    }

    #[test]
    fn test_services_dock_preferred_window_prefers_focused_then_first() -> Result<()> {
        // -- Setup & Fixtures
        let app = DockApp {
            key: "editor".to_owned(),
            name: "Editor".to_owned(),
            desktop_entry: None,
            windows: vec![
                DockWindow {
                    address: "0x1".to_owned(),
                },
                DockWindow {
                    address: "0x2".to_owned(),
                },
            ],
        };
        let focused = WindowId::new("0x2".to_owned());
        let elsewhere = WindowId::new("0x9".to_owned());

        // -- Exec
        let preferred = |focused| {
            app.preferred_window(focused)
                .map(|window| window.address.as_str())
        };

        // -- Check
        assert_eq!(preferred(Some(&focused)), Some("0x2"));
        assert_eq!(preferred(Some(&elsewhere)), Some("0x1"));
        assert_eq!(preferred(None), Some("0x1"));

        Ok(())
    }

    // -- Test Support

    fn window(class: &str, address: &str) -> CompositorWindow {
        CompositorWindow {
            class: class.to_owned(),
            address: address.to_owned(),
        }
    }
}

// endregion: --- Tests
