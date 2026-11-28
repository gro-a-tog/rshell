//! Dock model.
//!
//! The dock groups the running compositor windows by application. Each group
//! knows its desktop entry, so a click can either activate a running window or
//! start the application again.

#![allow(dead_code)]

use std::collections::BTreeMap;

use crate::services::app_launcher::AppCatalog;

/// One running window in the dock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DockWindow {
    pub address: String,
    pub title: String,
}

/// One dock application.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DockApp {
    /// The desktop entry id when the class maps to an entry. Otherwise the
    /// window class.
    pub key: String,
    /// The shown name. It is the entry name or the window class.
    pub name: String,
    /// The window class that the compositor reports.
    pub class: String,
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

    /// The number of running windows.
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
    /// The window title.
    pub title: String,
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
            class: window.class.clone(),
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
                title: window.title.clone(),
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
                class: String::new(),
                desktop_entry: Some(id.clone()),
                windows: Vec::new(),
            });
        }
    }
    ordered.extend(apps.into_values());
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::desktop_entry::DesktopEntry;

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
            categories: Vec::new(),
            startup_wm_class: class.map(str::to_owned),
            keywords: Vec::new(),
            only_show_in: Vec::new(),
            not_show_in: Vec::new(),
            try_exec: None,
        }
    }

    fn window(class: &str, address: &str, title: &str) -> CompositorWindow {
        CompositorWindow {
            class: class.to_owned(),
            address: address.to_owned(),
            title: title.to_owned(),
        }
    }

    #[test]
    fn favorites_keep_order_and_share_tiles_with_running_windows() {
        let catalog = AppCatalog::from_entries([
            entry("firefox", "Firefox", Some("firefox")),
            entry("editor", "Editor", None),
        ]);
        let dock = build_dock(
            &[
                window("firefox", "0x1", "Window"),
                window("other", "0x2", "Other"),
            ],
            &catalog,
            &[
                "editor".to_owned(),
                "missing".to_owned(),
                "firefox".to_owned(),
            ],
        );
        assert_eq!(
            dock.iter().map(|app| app.key.as_str()).collect::<Vec<_>>(),
            ["editor", "firefox", "other"]
        );
        assert!(!dock[0].is_running());
        assert_eq!(dock[0].desktop_entry.as_deref(), Some("editor"));
        assert_eq!(dock[1].window_count(), 1);
    }

    #[test]
    fn windows_of_one_app_are_grouped() {
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", Some("firefox"))]);
        let dock = build_dock(
            &[
                window("firefox", "0x1", "One"),
                window("firefox", "0x2", "Two"),
                window("code", "0x3", "Three"),
            ],
            &catalog,
            &[],
        );
        assert_eq!(dock.len(), 2);
        let firefox = dock
            .iter()
            .find(|app| app.key == "firefox")
            .expect("firefox dock app");
        assert_eq!(firefox.key, "firefox");
        assert_eq!(firefox.name, "Firefox");
        assert_eq!(firefox.window_count(), 2);
        assert!(firefox.is_running());
        assert_eq!(firefox.desktop_entry.as_deref(), Some("firefox"));

        let code = dock
            .iter()
            .find(|app| app.key == "code")
            .expect("code dock app");
        assert_eq!(code.key, "code");
        assert_eq!(code.name, "Code");
        assert_eq!(code.desktop_entry, None);
    }

    #[test]
    fn a_window_without_a_class_is_skipped() {
        let catalog = AppCatalog::default();
        let dock = build_dock(&[window("", "0x1", "One")], &catalog, &[]);
        assert!(dock.is_empty());
    }

    #[test]
    fn the_same_address_is_not_counted_twice() {
        let catalog = AppCatalog::default();
        let dock = build_dock(
            &[window("app", "0x1", "One"), window("app", "0x1", "One")],
            &catalog,
            &[],
        );
        assert_eq!(dock.len(), 1);
        assert_eq!(dock[0].window_count(), 1);
    }

    #[test]
    fn an_empty_window_list_has_no_dock_apps() {
        let catalog = AppCatalog::default();
        assert!(build_dock(&[], &catalog, &[]).is_empty());
    }
}
