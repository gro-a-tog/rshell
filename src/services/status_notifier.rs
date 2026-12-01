//! StatusNotifierWatcher service for the system tray.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use zbus::zvariant::{ObjectPath, OwnedValue};

use zbus::blocking::Connection;
use zbus::interface;
use zbus::zvariant::Value;

use crate::Result;
use crate::services::bus_name::{self, Claim};
use crate::services::tray_dock_state::TrayItemIdentity;

/// Bus name prefix used by StatusNotifierItem services.
pub const ITEM_PREFIX: &str = "org.kde.StatusNotifierItem-";

/// Bus name of the watcher service.
pub const WATCHER_BUS_NAME: &str = "org.kde.StatusNotifierWatcher";

/// Object path of the watcher service.
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";

/// Object path of a StatusNotifierItem.
pub const ITEM_PATH: &str = "/StatusNotifierItem";

/// Confirmed tray entry read from a StatusNotifierItem.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotifierItem {
    pub bus_name: String,
    pub object_path: String,
    pub id: String,
    pub title: String,
    pub status: String,
    pub icon_path: Option<PathBuf>,
    pub pixmap: Option<(u32, u32, Vec<u8>)>,
    pub menu_only: bool,

    /// The object path of the item menu, when the item publishes one.
    pub menu_path: Option<String>,
}

impl NotifierItem {
    pub fn is_visible(&self) -> bool {
        self.status != "Passive"
    }

    pub fn identity(&self) -> TrayItemIdentity {
        TrayItemIdentity::new(self.bus_name.clone(), self.object_path.clone())
    }
}

/// Shared registry of confirmed tray entries.
pub type Registry = Arc<Mutex<Entries>>;

/// The confirmed tray entries, and the registrations the running scan must
/// keep.
#[derive(Debug, Default)]
pub struct Entries {
    items: BTreeMap<TrayItemIdentity, NotifierItem>,

    /// The identities that registered since the running scan copied the keys.
    registered: BTreeSet<TrayItemIdentity>,
}

impl Entries {
    /// File the item of an app that called `RegisterStatusNotifierItem`.
    fn register(&mut self, item: NotifierItem) {
        let identity = item.identity();
        self.registered.insert(identity.clone());
        self.items.insert(identity, item);
    }

    /// Start a scan, and return the keys it may find departed.
    fn begin_scan(&mut self) -> Vec<TrayItemIdentity> {
        self.registered.clear();
        self.items.keys().cloned().collect()
    }

    /// Finish a scan: remove the departed keys, then file the items it read.
    ///
    /// A departed key that registered again since [`Self::begin_scan`] stays.
    /// `ListNames` missed its bus name, but its app has started again under
    /// the same name and registered, so the item is live.
    fn finish_scan(&mut self, departed: &BTreeSet<TrayItemIdentity>, items: Vec<NotifierItem>) {
        for id in departed {
            if !self.registered.contains(id) {
                self.items.remove(id);
            }
        }
        for item in items {
            self.items.insert(item.identity(), item);
        }
    }
}

/// The watcher interface served at the StatusNotifierWatcher path.
pub struct WatcherInterface {
    registry: Registry,
}

#[interface(name = "org.kde.StatusNotifierWatcher")]
impl WatcherInterface {
    #[zbus(property)]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .values()
            .map(|item| item.bus_name.clone())
            .collect()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn register_status_notifier_item(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        service: &str,
    ) {
        let service = if service.starts_with('/') {
            let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
            format!("{sender}{service}")
        } else {
            service.to_owned()
        };
        if let Some(item) = read_item(&service) {
            self.registry
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .register(item);
        }
    }

    fn register_status_notifier_host(&self, _service: &str) {}
}

fn parse_service_and_path(service: &str) -> (&str, &str) {
    if let Some(idx) = service.find('/')
        && service[idx..].starts_with('/')
    {
        let (bus, path) = service.split_at(idx);
        return (bus, path);
    }
    (service, ITEM_PATH)
}

/// Read one StatusNotifierItem from the session bus.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
pub fn read_item(service: &str) -> Option<NotifierItem> {
    let conn = Connection::session().ok()?;
    read_item_with(&conn, service)
}

/// Read one StatusNotifierItem using an existing connection.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
pub fn read_item_with(conn: &Connection, service: &str) -> Option<NotifierItem> {
    let (bus_name, object_path) = parse_service_and_path(service);
    let proxy = zbus::blocking::Proxy::new(
        conn,
        bus_name,
        object_path,
        "org.freedesktop.DBus.Properties",
    )
    .ok()?;
    let properties = [
        "org.kde.StatusNotifierItem",
        "org.freedesktop.StatusNotifierItem",
    ]
    .into_iter()
    .find_map(|interface| {
        proxy
            .call::<_, _, HashMap<String, OwnedValue>>("GetAll", &(interface,))
            .ok()
            .filter(|values| !values.is_empty())
    })?;
    let string = |key: &str| {
        properties
            .get(key)
            .and_then(|value| value.downcast_ref::<String>().ok())
            .unwrap_or_default()
    };
    let status = string("Status");
    let mut icon_name = string("IconName");
    let mut pixmap = read_pixmap(&properties, "IconPixmap");
    if status == "NeedsAttention" {
        let attention = string("AttentionIconName");
        let attention_pixmap = read_pixmap(&properties, "AttentionIconPixmap");
        if !attention.is_empty() || attention_pixmap.is_some() {
            icon_name = attention;
            pixmap = attention_pixmap;
        }
    }
    let theme = string("IconThemePath");
    let icon_path = (!theme.is_empty()
        && std::path::Path::new(&theme).is_absolute()
        && !icon_name.contains('/'))
    .then(|| PathBuf::from(&theme))
    .and_then(|dir| {
        ["", ".png", ".svg"]
            .into_iter()
            .map(|ext| dir.join(format!("{icon_name}{ext}")))
            .find(|p| p.is_file())
    })
    .or_else(|| super::desktop_entry::icon_path(&icon_name));
    let menu_path = properties
        .get("Menu")
        .and_then(|value| {
            value
                .downcast_ref::<ObjectPath<'_>>()
                .ok()
                .map(|path| path.to_string())
                .or_else(|| value.downcast_ref::<String>().ok())
        })
        .filter(|path| path != "/" && path != "/NO_DBUSMENU" && path.starts_with('/'));
    Some(NotifierItem {
        bus_name: bus_name.to_owned(),
        object_path: object_path.to_owned(),
        id: string("Id"),
        title: string("Title"),
        status,
        icon_path,
        pixmap,
        menu_only: properties
            .get("ItemIsMenu")
            .and_then(|v| v.downcast_ref::<bool>().ok())
            .unwrap_or(false),
        menu_path,
    })
}

fn read_pixmap(properties: &HashMap<String, OwnedValue>, key: &str) -> Option<(u32, u32, Vec<u8>)> {
    let images: Vec<(i32, i32, Vec<u8>)> =
        properties.get(key)?.try_clone().ok()?.try_into().ok()?;
    let (width, height, mut bytes) = images
        .into_iter()
        .filter(|(w, h, pixels)| {
            (1..=512).contains(w) && (1..=512).contains(h) && pixels.len() == (w * h * 4) as usize
        })
        .min_by_key(|(w, h, _)| (w.max(h) - 24).abs())?;
    for p in bytes.as_chunks_mut::<4>().0 {
        *p = [p[3], p[2], p[1], p[0]];
    }
    Some((width as u32, height as u32, bytes))
}

/// Registry of confirmed tray entries with a watcher service.
pub struct StatusNotifier {
    conn: Connection,
    registry: Registry,

    /// The bus name the watcher service asked for.
    bus_name: String,
}

impl StatusNotifier {
    /// Register the watcher service under `bus_name` and start tracking items.
    ///
    /// The shell passes [`WATCHER_BUS_NAME`]. Session-bus tests pass a name of
    /// their own, so tests that run in parallel never compete for one name.
    ///
    /// When another program owns `bus_name`, the watcher waits for it: see
    /// [`Self::claim`]. It serves [`WATCHER_PATH`] from the start, so
    /// applications that register when the name changes owner reach it.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    pub fn register(bus_name: &str) -> zbus::Result<Self> {
        let conn = zbus::blocking::connection::Builder::session()?
            .method_timeout(std::time::Duration::from_millis(750))
            .build()?;
        let registry = Registry::default();
        let interface = WatcherInterface {
            registry: registry.clone(),
        };
        conn.object_server().at(WATCHER_PATH, interface)?;
        bus_name::claim(&conn, bus_name)?;
        let notifier = Self {
            conn,
            registry,
            bus_name: bus_name.to_owned(),
        };
        notifier.scan_items();
        Ok(notifier)
    }

    /// Scan the bus for known StatusNotifierItem services.
    ///
    /// The scan copies the registry keys before it calls `ListNames`, and
    /// removes only copied keys whose bus name is missing from the reply. An
    /// app that registers during the scan may have connected after
    /// `ListNames`, or started again under the name the reply missed, so the
    /// scan keeps its item and leaves it to the next scan.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    pub fn scan_items(&self) {
        let Ok(proxy) = zbus::blocking::Proxy::new(
            &self.conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        ) else {
            return;
        };
        let known = self
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .begin_scan();
        let Ok(names) = proxy.call::<_, _, Vec<String>>("ListNames", &()) else {
            return;
        };
        let active: HashSet<_> = names.iter().collect();
        let (mut identities, departed): (BTreeSet<_>, BTreeSet<_>) = known
            .into_iter()
            .partition(|id| active.contains(&id.bus_name));
        for name in &names {
            if name.starts_with(ITEM_PREFIX)
                || name.starts_with("org.freedesktop.StatusNotifierItem-")
            {
                identities.insert(TrayItemIdentity::new(name, ITEM_PATH));
            }
        }
        let items: Vec<_> = identities
            .into_iter()
            .filter_map(|id| {
                read_item_with(&self.conn, &format!("{}{}", id.bus_name, id.object_path))
            })
            .collect();
        self.registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .finish_scan(&departed, items);
    }

    /// Confirmed tray entries.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    pub fn items(&self) -> Vec<NotifierItem> {
        self.registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .values()
            .cloned()
            .collect()
    }

    /// Whether the watcher service owns its bus name, or still waits for it.
    pub fn claim(&self) -> zbus::Result<Claim> {
        bus_name::claim(&self.conn, &self.bus_name)
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    pub fn menu(&self, identity: &TrayItemIdentity, parent: i32) -> Result<Vec<MenuItem>> {
        let item = self
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .get(identity)
            .cloned()
            .ok_or("Tray item disappeared")?;
        let Some(path) = item.menu_path else {
            let proxy = zbus::blocking::Proxy::new(
                &self.conn,
                identity.bus_name.as_str(),
                identity.object_path.as_str(),
                "org.kde.StatusNotifierItem",
            )?;
            proxy.call::<_, _, ()>("ContextMenu", &(0_i32, 0_i32))?;
            return Ok(Vec::new());
        };
        let proxy = menu_proxy(&self.conn, identity, &path)?;
        let _ = proxy.call::<_, _, bool>("AboutToShow", &(parent,));
        let (_, (_, _, children)): (u32, MenuLayout) =
            proxy.call("GetLayout", &(parent, 1_i32, Vec::<String>::new()))?;
        Ok(children
            .into_iter()
            .take(256)
            .filter_map(|child| {
                let layout: zbus::zvariant::Structure = child.try_into().ok()?;
                let (id, props, _): MenuLayout = layout.try_into().ok()?;
                let flag = |key, default| {
                    props
                        .get(key)
                        .and_then(|v| v.downcast_ref::<bool>().ok())
                        .unwrap_or(default)
                };
                let text = |key| {
                    props
                        .get(key)
                        .and_then(|v| v.downcast_ref::<String>().ok())
                        .unwrap_or_default()
                };
                flag("visible", true).then(|| MenuItem {
                    id,
                    label: text("label")
                        .replace("__", "\u{0}")
                        .replace('_', "")
                        .replace('\u{0}', "_"),
                    enabled: flag("enabled", true),
                    submenu: text("children-display") == "submenu",
                    separator: text("type") == "separator",
                    checked: props
                        .get("toggle-state")
                        .and_then(|v| v.downcast_ref::<i32>().ok())
                        .map(|v| v == 1),
                })
            })
            .collect())
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    pub fn choose_menu(&self, identity: &TrayItemIdentity, id: i32) -> Result<()> {
        let path = self
            .registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .get(identity)
            .and_then(|item| item.menu_path.clone())
            .ok_or("Tray menu disappeared")?;
        menu_proxy(&self.conn, identity, &path)?
            .call::<_, _, ()>("Event", &(id, "clicked", Value::new(0_i32), 0_u32))?;
        Ok(())
    }

    /// Activate one tray item.
    ///
    /// The item owns the activation, so the call goes to the item service.
    pub fn activate(&self, identity: &TrayItemIdentity) -> Result<()> {
        activate_item_with_identity(&self.conn, identity)
    }
}

type MenuLayout = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub submenu: bool,
    pub separator: bool,
    pub checked: Option<bool>,
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn menu_proxy<'a>(
    conn: &Connection,
    identity: &'a TrayItemIdentity,
    path: &'a str,
) -> Result<zbus::blocking::Proxy<'a>> {
    Ok(zbus::blocking::Proxy::new(
        conn,
        identity.bus_name.as_str(),
        path,
        "com.canonical.dbusmenu",
    )?)
}

/// Activate one StatusNotifierItem using an explicit service and object path.
///
/// Newer items publish `Activate()` without arguments. Older items publish
/// `Activate(x, y)`. The call tries the new form first and falls back to the
/// old form when the item rejects it.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
pub fn activate_item_with_identity(conn: &Connection, identity: &TrayItemIdentity) -> Result<()> {
    let proxy = zbus::blocking::Proxy::new(
        conn,
        identity.bus_name.as_str(),
        identity.object_path.as_str(),
        "org.kde.StatusNotifierItem",
    )?;
    match proxy.call::<_, _, ()>("Activate", &()) {
        Ok(()) => Ok(()),
        Err(first) => proxy
            .call::<_, _, ()>("Activate", &(0i32, 0i32))
            .map_err(|second| format!("{second} (first attempt: {first})").into()),
    }
}

/// Convert a notifier item into the shell tray entry shape.
pub fn to_tray_entry(item: &NotifierItem) -> crate::services::tray_dock_state::TrayEntry {
    let mut entry = crate::services::tray_dock_state::TrayEntry::new(item.identity());
    if !item.title.is_empty() {
        entry.title = Some(item.title.clone());
    }
    if !item.id.is_empty() {
        entry.tooltip = Some(item.id.clone());
    }
    entry.icon_path = item.icon_path.clone();
    entry.menu_only = item.menu_only;
    entry.visible = item.is_visible();
    entry
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_status_notifier_is_visible_follows_status_and_title() -> Result<()> {
        // -- Setup & Fixtures
        let item = NotifierItem {
            bus_name: "org.kde.StatusNotifierItem-1-1".to_owned(),
            object_path: "/StatusNotifierItem".to_owned(),
            id: "fixture".to_owned(),
            title: "Fixture".to_owned(),
            status: "Active".to_owned(),
            menu_path: None,
            icon_path: None,
            pixmap: None,
            menu_only: false,
        };

        // -- Exec & Check
        assert!(item.is_visible());

        let passive = NotifierItem {
            status: "Passive".to_owned(),
            ..item.clone()
        };
        assert!(!passive.is_visible());

        let untitled = NotifierItem {
            title: String::new(),
            ..item
        };
        assert!(untitled.is_visible());

        Ok(())
    }

    #[test]
    fn test_services_status_notifier_finish_scan_removes_departed_key() -> Result<()> {
        // -- Setup & Fixtures
        let mut entries = Entries::default();
        let departed = fixture_item("org.example.Departed");
        let staying = fixture_item("org.example.Staying");
        entries.register(departed.clone());
        entries.register(staying.clone());

        // -- Exec
        let known = entries.begin_scan();
        entries.finish_scan(&BTreeSet::from([departed.identity()]), Vec::new());

        // -- Check
        assert_eq!(known, [departed.identity(), staying.identity()]);
        assert_eq!(entries.items.into_values().collect::<Vec<_>>(), [staying]);

        Ok(())
    }

    #[test]
    fn test_services_status_notifier_finish_scan_keeps_key_registered_since_begin_scan()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut entries = Entries::default();
        let first_run = fixture_item("org.example.Restarted");
        let second_run = NotifierItem {
            title: "Second run".to_owned(),
            ..first_run.clone()
        };
        entries.register(first_run.clone());

        // -- Exec
        // The scan misses the name in ListNames, then the app starts again
        // under that name and registers before the scan finishes.
        entries.begin_scan();
        entries.register(second_run.clone());
        entries.finish_scan(&BTreeSet::from([first_run.identity()]), Vec::new());

        // -- Check
        assert_eq!(
            entries.items.values().collect::<Vec<_>>(),
            [&second_run],
            "Should keep the item that registered during the scan"
        );

        // The next scan removes it once its app has left for good.
        entries.begin_scan();
        entries.finish_scan(&BTreeSet::from([second_run.identity()]), Vec::new());
        assert!(entries.items.is_empty());

        Ok(())
    }

    #[test]
    fn test_services_status_notifier_to_tray_entry_maps_item() -> Result<()> {
        // -- Setup & Fixtures
        let item = NotifierItem {
            bus_name: "org.kde.StatusNotifierItem-1-1".to_owned(),
            object_path: "/StatusNotifierItem".to_owned(),
            id: "fixture".to_owned(),
            title: "Fixture".to_owned(),
            status: "Active".to_owned(),
            menu_path: None,
            icon_path: None,
            pixmap: None,
            menu_only: false,
        };

        // -- Exec
        let entry = to_tray_entry(&item);

        // -- Check
        assert_eq!(entry.app_id, "org.kde.StatusNotifierItem-1-1");
        assert_eq!(entry.title.as_deref(), Some("Fixture"));
        assert!(entry.visible);

        Ok(())
    }

    // -- Test Support

    /// An item that `bus_name` serves at [`ITEM_PATH`].
    fn fixture_item(bus_name: &str) -> NotifierItem {
        NotifierItem {
            bus_name: bus_name.to_owned(),
            object_path: ITEM_PATH.to_owned(),
            id: "fixture".to_owned(),
            title: "Fixture".to_owned(),
            status: "Active".to_owned(),
            menu_path: None,
            icon_path: None,
            pixmap: None,
            menu_only: false,
        }
    }
}

#[cfg(test)]
mod dbus_tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::tray_worker::{TrayCommand, TrayResult, TrayWorker};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_status_notifier_menu_loads_and_dispatches_to_item() -> Result<()> {
        // -- Setup & Fixtures
        let name = format!("org.kde.StatusNotifierItem-{}-7", std::process::id());
        let events = Arc::new(AtomicUsize::new(0));
        let _item = zbus::blocking::connection::Builder::session()?
            .name(name.clone())?
            .serve_at(
                ITEM_PATH,
                FixtureItem {
                    id: "menu-fixture".into(),
                    category: "ApplicationStatus".into(),
                    title: "Menu fixture".into(),
                    status: "Active".into(),
                    icon_name: String::new(),
                    activate_calls: Arc::new(AtomicUsize::new(0)),
                },
            )?
            .serve_at("/MenuBar", FixtureMenu(events.clone()))?
            .build()?;
        let notifier = StatusNotifier::register(&unique_watcher_name("menu"))?;
        let identity = TrayItemIdentity::new(name, ITEM_PATH);

        // -- Exec & Check
        let menu = notifier.menu(&identity, 0)?;
        assert_eq!(menu.len(), 1);
        assert_eq!(menu[0].label, "Record");
        notifier.choose_menu(&identity, menu[0].id)?;
        assert_eq!(events.load(Ordering::SeqCst), 1);

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_status_notifier_register_private_bus_watcher_finds_item() -> Result<()> {
        // -- Setup & Fixtures
        let item_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        let watcher_name = unique_watcher_name("finds_item");
        let activate_calls = Arc::new(AtomicUsize::new(0));
        let item_conn = zbus::blocking::connection::Builder::session()?
            .name(item_name.clone())?
            .serve_at(
                ITEM_PATH,
                FixtureItem {
                    id: "fixture".to_owned(),
                    category: "ApplicationStatus".to_owned(),
                    title: "Fixture Tray".to_owned(),
                    status: "Active".to_owned(),
                    icon_name: "fixture-icon".to_owned(),
                    activate_calls: activate_calls.clone(),
                },
            )?
            .build()?;

        // -- Exec
        let watcher = StatusNotifier::register(&watcher_name)?;

        // -- Check
        assert_eq!(watcher.claim()?, Claim::Owned);

        // The item registered after the watcher started, so scan again.
        watcher.scan_items();
        let items = watcher.items();
        let found = items
            .iter()
            .find(|item| item.bus_name == item_name)
            .ok_or("Should find the fixture item")?;
        assert_eq!(found.id, "fixture");
        assert_eq!(found.title, "Fixture Tray");
        assert_eq!(found.status, "Active");
        assert_eq!(found.menu_path.as_deref(), Some("/MenuBar"));
        assert!(found.is_visible());

        // The activation reaches the item service.
        watcher.activate(&found.identity())?;
        assert_eq!(activate_calls.load(Ordering::SeqCst), 1);

        // The watcher service must be visible on the bus.
        let client = zbus::blocking::Connection::session()?;
        let bus = zbus::blocking::Proxy::new(
            &client,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )?;
        let names: Vec<String> = bus.call("ListNames", &())?;
        assert!(
            names.contains(&watcher_name),
            "watcher name missing: {names:?}"
        );

        // The watcher must publish its registered item list.
        let proxy = zbus::blocking::Proxy::new(
            &client,
            watcher_name.as_str(),
            WATCHER_PATH,
            "org.freedesktop.DBus.Properties",
        )?;
        let value: zbus::zvariant::OwnedValue = proxy.call(
            "Get",
            &(
                "org.kde.StatusNotifierWatcher",
                "RegisteredStatusNotifierItems",
            ),
        )?;
        let listed: Vec<String> = match &*value {
            Value::Array(items) => items
                .iter()
                .filter_map(|item| item.downcast_ref::<String>().ok())
                .collect(),
            _ => Vec::new(),
        };
        assert!(listed.contains(&item_name), "watcher list: {listed:?}");

        drop(item_conn);

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_status_notifier_register_second_watcher_leaves_the_name_with_the_first()
    -> Result<()> {
        // -- Setup & Fixtures
        let watcher_name = unique_watcher_name("second_watcher");
        let first = StatusNotifier::register(&watcher_name)?;
        let client = zbus::blocking::Connection::session()?;
        let owner = || name_owner(&client, &watcher_name);
        let first_owner = owner()?;

        // -- Exec
        // A second shell starts beside the first, as a test mode does, and
        // then exits.
        let second = StatusNotifier::register(&watcher_name)?;
        let second_claim = second.claim()?;
        let owner_beside_second = owner()?;
        drop(second);
        let owner_after_second = owner()?;

        // -- Check
        assert_eq!(
            second_claim,
            Claim::Waiting,
            "Should make the second watcher wait for the name"
        );
        assert_eq!(first.claim()?, Claim::Owned);
        assert_eq!(owner_beside_second, first_owner);
        assert_eq!(owner_after_second, first_owner);

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_status_notifier_register_waiting_watcher_takes_the_name_when_the_owner_exits()
    -> Result<()> {
        // -- Setup & Fixtures
        let watcher_name = unique_watcher_name("waiting_watcher");
        let first = StatusNotifier::register(&watcher_name)?;
        let first_owner = first
            .conn
            .unique_name()
            .ok_or("Should have a unique name on the bus")?
            .to_string();
        // The new shell starts while the old one still owns the name.
        let worker = TrayWorker::spawn_with(watcher_name.clone())?;
        let beside_first = worker.result_rx.recv_timeout(Duration::from_secs(5))?;
        let client = zbus::blocking::Connection::session()?;
        let owner_beside_first = name_owner(&client, &watcher_name)?;

        // -- Exec
        // The old shell exits.
        drop(first);
        let after_first = loop {
            match worker.result_rx.recv_timeout(Duration::from_secs(2))? {
                TrayResult::Items(_) => {}
                result => break result,
            }
        };

        // -- Check
        assert!(
            matches!(beside_first, TrayResult::Watcher(Claim::Waiting)),
            "Should wait for the name: {beside_first:?}"
        );
        assert_eq!(owner_beside_first, first_owner);
        assert!(
            matches!(after_first, TrayResult::Watcher(Claim::Owned)),
            "Should own the name: {after_first:?}"
        );
        assert_ne!(name_owner(&client, &watcher_name)?, first_owner);

        // It now acts as the watcher: an app that registers with the name
        // reaches it and is shown.
        let app = zbus::blocking::connection::Builder::session()?
            .serve_at(
                ITEM_PATH,
                FixtureItem {
                    id: "after".to_owned(),
                    category: "ApplicationStatus".to_owned(),
                    title: "After Tray".to_owned(),
                    status: "Active".to_owned(),
                    icon_name: String::new(),
                    activate_calls: Arc::new(AtomicUsize::new(0)),
                },
            )?
            .build()?;
        register_by_path(&app, &watcher_name)?;
        wait_until_shown(&worker, &unique_identity(&app)?)?;

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_status_notifier_register_takes_the_name_from_an_owner_that_allows_it()
    -> Result<()> {
        // -- Setup & Fixtures
        let watcher_name = unique_watcher_name("replaceable_owner");
        let replaceable = zbus::blocking::Connection::session()?;
        replaceable.request_name_with_flags(
            watcher_name.as_str(),
            zbus::fdo::RequestNameFlags::AllowReplacement | zbus::fdo::RequestNameFlags::DoNotQueue,
        )?;
        let client = zbus::blocking::Connection::session()?;
        let replaceable_owner = name_owner(&client, &watcher_name)?;

        // -- Exec
        let watcher = StatusNotifier::register(&watcher_name)?;
        let owner_beside_watcher = name_owner(&client, &watcher_name)?;

        // -- Check
        let watcher_owner = watcher
            .conn
            .unique_name()
            .ok_or("Should have a unique name on the bus")?;
        assert_eq!(watcher.claim()?, Claim::Owned);
        assert_ne!(owner_beside_watcher, replaceable_owner);
        assert_eq!(owner_beside_watcher, watcher_owner.as_str());

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_status_notifier_register_custom_item_path_and_activates_on_private_bus()
    -> Result<()> {
        // -- Setup & Fixtures
        let watcher_name = unique_watcher_name("custom_item_path");
        let worker = TrayWorker::spawn_with(watcher_name.clone())?;
        assert!(matches!(
            worker.result_rx.recv_timeout(Duration::from_secs(5)),
            Ok(TrayResult::Watcher(Claim::Owned))
        ));
        let item_name = format!("org.kde.StatusNotifierItem-{}-2", std::process::id());
        let activate_calls = Arc::new(AtomicUsize::new(0));
        let item_conn = zbus::blocking::connection::Builder::session()?
            .name(item_name.clone())?
            .serve_at(
                "/CustomItem",
                FixtureItem {
                    id: "custom".to_owned(),
                    category: "ApplicationStatus".to_owned(),
                    title: "Custom Tray".to_owned(),
                    status: "Active".to_owned(),
                    icon_name: "custom-icon".to_owned(),
                    activate_calls: activate_calls.clone(),
                },
            )?
            .build()?;
        let sender = item_conn
            .unique_name()
            .ok_or("Should have the item unique name")?
            .as_str()
            .to_owned();

        let watcher_proxy = zbus::blocking::Proxy::new(
            &item_conn,
            watcher_name.as_str(),
            WATCHER_PATH,
            "org.kde.StatusNotifierWatcher",
        )?;

        // -- Exec & Check
        watcher_proxy.call::<_, _, ()>("RegisterStatusNotifierItem", &("/CustomItem",))?;

        let deadline = Instant::now() + Duration::from_secs(5);
        let identity = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for tray items");
            match worker.result_rx.recv_timeout(remaining) {
                Ok(TrayResult::Items(items)) => {
                    if let Some(item) = items
                        .iter()
                        .find(|item| item.entry.object_path == "/CustomItem")
                    {
                        break item.entry.identity();
                    }
                }
                Ok(_) => {}
                Err(error) => panic!("waiting for tray items: {error}"),
            }
        };
        assert_eq!(identity.bus_name, sender);
        assert_eq!(identity.object_path, "/CustomItem");

        worker
            .cmd_tx
            .send(TrayCommand::Activate(identity.clone()))?;
        loop {
            match worker.result_rx.recv_timeout(Duration::from_secs(2))? {
                TrayResult::Activated => break,
                TrayResult::ActivateFailed(error) => {
                    panic!("activate {identity:?}: {error}");
                }
                _ => {}
            }
        }
        assert_eq!(activate_calls.load(Ordering::SeqCst), 1);

        drop(item_conn);

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_status_notifier_scan_items_keeps_path_registration_during_scan() -> Result<()>
    {
        // -- Setup & Fixtures
        let watcher_name = unique_watcher_name("registration_during_scan");
        let worker = TrayWorker::spawn_with(watcher_name.clone())?;
        assert!(matches!(
            worker.result_rx.recv_timeout(Duration::from_secs(5)),
            Ok(TrayResult::Watcher(Claim::Owned))
        ));

        let slow_app = ScanHold::start(&worker, &watcher_name)?;

        // -- Exec
        let held_at = slow_app.hold_next_scan()?;

        // An app that connects now is missing from that scan's ListNames.
        let late_app = zbus::blocking::connection::Builder::session()?
            .serve_at(
                ITEM_PATH,
                FixtureItem {
                    id: "late".to_owned(),
                    category: "ApplicationStatus".to_owned(),
                    title: "Late Tray".to_owned(),
                    status: "Active".to_owned(),
                    icon_name: "late-icon".to_owned(),
                    activate_calls: Arc::new(AtomicUsize::new(0)),
                },
            )?
            .build()?;
        register_by_path(&late_app, &watcher_name)?;
        slow_app.release(held_at)?;

        // -- Check
        let late = unique_identity(&late_app)?;
        wait_until_shown(&worker, &late)?;

        // It stays through the next three scans. The worker publishes items
        // only when they change, so a scan that dropped it would publish
        // items without it.
        let until = Instant::now() + Duration::from_millis(1500);
        loop {
            let remaining = until.saturating_duration_since(Instant::now());
            match worker.result_rx.recv_timeout(remaining) {
                Ok(TrayResult::Items(items)) => {
                    if !items.iter().any(|item| item.entry.identity() == late) {
                        return Err(format!("Should keep showing {late:?}").into());
                    }
                }
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(error) => return Err(error.into()),
            }
        }

        drop(late_app);

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_status_notifier_scan_items_keeps_name_reowned_during_scan() -> Result<()> {
        // -- Setup & Fixtures
        let watcher_name = unique_watcher_name("name_reowned_during_scan");
        let worker = TrayWorker::spawn_with(watcher_name.clone())?;
        assert!(matches!(
            worker.result_rx.recv_timeout(Duration::from_secs(5)),
            Ok(TrayResult::Watcher(Claim::Owned))
        ));
        let slow_app = ScanHold::start(&worker, &watcher_name)?;

        // An app that registers under a well-known name without the item
        // prefix. No scan finds such a name by itself.
        let name = format!("org.rshell.Test{}.NamedItem", std::process::id());
        let identity = TrayItemIdentity::new(name.as_str(), ITEM_PATH);
        let first_run = register_by_name(&name, "First run", &watcher_name)?;
        wait_until_shown(&worker, &identity)?;

        // -- Exec
        // The app exits while one scan is held, so the next scan copies the
        // app's key and then misses its name in ListNames.
        let held_at = slow_app.hold_next_scan()?;
        first_run.release_name(name.as_str())?;
        drop(first_run);
        slow_app.release(held_at)?;

        // While that next scan is held, the app starts again, owns the same
        // name, and registers.
        let held_at = slow_app.hold_next_scan()?;
        let second_run = register_by_name(&name, "Second run", &watcher_name)?;
        slow_app.release(held_at)?;

        // -- Check
        // The item stays through the next three scans. The worker publishes
        // items only when they change, so a scan that dropped it would publish
        // items without it.
        let until = Instant::now() + Duration::from_millis(1500);
        let mut shown_title = None;
        loop {
            let remaining = until.saturating_duration_since(Instant::now());
            match worker.result_rx.recv_timeout(remaining) {
                Ok(TrayResult::Items(items)) => {
                    let item = items
                        .iter()
                        .find(|item| item.entry.identity() == identity)
                        .ok_or(format!("Should keep showing {identity:?}"))?;
                    shown_title.clone_from(&item.entry.title);
                }
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(error) => return Err(error.into()),
            }
        }
        assert_eq!(shown_title.as_deref(), Some("Second run"));

        drop(second_run);

        Ok(())
    }

    // -- Test Support

    /// An app the tray shows, whose next read holds the scan that makes it.
    struct ScanHold {
        /// Keeps the app on the bus.
        _app: zbus::blocking::Connection,
        armed: Arc<AtomicBool>,
        held: mpsc::Receiver<()>,
        release: mpsc::Sender<()>,
    }

    impl ScanHold {
        /// Register a [`HeldItem`] by object path, and wait until the tray
        /// shows it.
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
        fn start(worker: &TrayWorker, watcher_name: &str) -> Result<Self> {
            let armed = Arc::new(AtomicBool::new(false));
            let (held_tx, held) = mpsc::channel();
            let (release, release_rx) = mpsc::channel();
            let app = zbus::blocking::connection::Builder::session()?
                .serve_at(
                    ITEM_PATH,
                    HeldItem {
                        armed: armed.clone(),
                        held: held_tx,
                        release: Mutex::new(release_rx),
                    },
                )?
                .build()?;
            register_by_path(&app, watcher_name)?;
            wait_until_shown(worker, &unique_identity(&app)?)?;
            Ok(Self {
                _app: app,
                armed,
                held,
                release,
            })
        }

        /// Wait until the next scan reads the app. That scan then stays
        /// between its `ListNames` and its registry update until
        /// [`Self::release`]. Returns when the hold began.
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
        fn hold_next_scan(&self) -> Result<Instant> {
            self.armed.store(true, Ordering::SeqCst);
            self.held.recv_timeout(Duration::from_secs(5))?;
            Ok(Instant::now())
        }

        /// Let the held scan continue.
        ///
        /// The scan stops waiting by itself at the 750 ms method timeout that
        /// `StatusNotifier::register` sets. What the test did after that
        /// landed between scans and proves nothing, so this fails then.
        fn release(&self, held_at: Instant) -> Result<()> {
            let held_for = held_at.elapsed();
            if held_for >= Duration::from_millis(500) {
                return Err(
                    format!("Should act while the scan waits, but it took {held_for:?}").into(),
                );
            }
            self.release.send(())?;
            Ok(())
        }
    }

    /// Register the item that `app` serves at [`ITEM_PATH`] by its object
    /// path, so the watcher files it under the app's unique bus name.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn register_by_path(app: &zbus::blocking::Connection, watcher_name: &str) -> Result<()> {
        zbus::blocking::Proxy::new(
            app,
            watcher_name,
            WATCHER_PATH,
            "org.kde.StatusNotifierWatcher",
        )?
        .call::<_, _, ()>("RegisterStatusNotifierItem", &(ITEM_PATH,))?;
        Ok(())
    }

    /// Start an app that owns `name`, serves an item titled `title` at
    /// [`ITEM_PATH`], and registers it under that name.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn register_by_name(
        name: &str,
        title: &str,
        watcher_name: &str,
    ) -> Result<zbus::blocking::Connection> {
        let app = zbus::blocking::connection::Builder::session()?
            .name(name.to_owned())?
            .serve_at(
                ITEM_PATH,
                FixtureItem {
                    id: "named".to_owned(),
                    category: "ApplicationStatus".to_owned(),
                    title: title.to_owned(),
                    status: "Active".to_owned(),
                    icon_name: String::new(),
                    activate_calls: Arc::new(AtomicUsize::new(0)),
                },
            )?
            .build()?;
        zbus::blocking::Proxy::new(
            &app,
            watcher_name,
            WATCHER_PATH,
            "org.kde.StatusNotifierWatcher",
        )?
        .call::<_, _, ()>("RegisterStatusNotifierItem", &(name,))?;
        Ok(app)
    }

    /// The identity of the item that `app` serves at [`ITEM_PATH`] and
    /// registered by its object path.
    fn unique_identity(app: &zbus::blocking::Connection) -> Result<TrayItemIdentity> {
        let name = app.unique_name().ok_or("Should have a unique name")?;
        Ok(TrayItemIdentity::new(name.as_str(), ITEM_PATH))
    }

    /// Wait until the tray worker publishes items that include `identity`.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn wait_until_shown(worker: &TrayWorker, identity: &TrayItemIdentity) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match worker.result_rx.recv_timeout(remaining) {
                Ok(TrayResult::Items(items))
                    if items.iter().any(|item| item.entry.identity() == *identity) =>
                {
                    return Ok(());
                }
                Ok(_) => {}
                Err(error) => return Err(format!("Should show {identity:?}: {error}").into()),
            }
        }
    }

    /// The unique name of the connection that owns `watcher_name`.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn name_owner(client: &zbus::blocking::Connection, watcher_name: &str) -> Result<String> {
        let bus = zbus::blocking::Proxy::new(
            client,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )?;
        Ok(bus.call("GetNameOwner", &(watcher_name,))?)
    }

    /// A watcher bus name that no other test or process on the bus uses.
    ///
    /// Tests run in parallel, so each one registers its watcher under its own
    /// name instead of [`WATCHER_BUS_NAME`].
    fn unique_watcher_name(test: &str) -> String {
        format!("{WATCHER_BUS_NAME}.test_{}_{test}", std::process::id())
    }

    /// A minimal StatusNotifierItem used as a private-bus fixture.
    struct FixtureItem {
        id: String,
        category: String,
        title: String,
        status: String,
        icon_name: String,
        activate_calls: Arc<AtomicUsize>,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl FixtureItem {
        #[zbus(property)]
        fn id(&self) -> String {
            self.id.clone()
        }

        #[zbus(property)]
        fn category(&self) -> String {
            self.category.clone()
        }

        #[zbus(property)]
        fn title(&self) -> String {
            self.title.clone()
        }

        #[zbus(property)]
        fn status(&self) -> String {
            self.status.clone()
        }

        #[zbus(property)]
        fn icon_name(&self) -> String {
            self.icon_name.clone()
        }

        #[zbus(property)]
        fn menu(&self) -> String {
            "/MenuBar".to_owned()
        }

        fn activate(&self, _x: i32, _y: i32) {
            self.activate_calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// A StatusNotifierItem that holds the next read of it once armed.
    ///
    /// The armed read sends on `held`, then waits on `release`. A scan that
    /// makes that read stays between its `ListNames` and its registry update
    /// until the test releases it.
    struct HeldItem {
        armed: Arc<AtomicBool>,
        held: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl HeldItem {
        #[zbus(property)]
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
        fn id(&self) -> String {
            if self.armed.swap(false, Ordering::SeqCst) {
                let _ = self.held.send(());
                let _ = self
                    .release
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .recv_timeout(Duration::from_secs(5));
            }
            "held".to_owned()
        }
    }

    struct FixtureMenu(Arc<AtomicUsize>);

    #[zbus::interface(name = "com.canonical.dbusmenu")]
    impl FixtureMenu {
        fn get_layout(
            &self,
            parent: i32,
            depth: i32,
            _properties: Vec<String>,
        ) -> zbus::fdo::Result<(u32, MenuLayout)> {
            assert_eq!(depth, 1);
            let label = OwnedValue::try_from(Value::new("_Record")).map_err(zbus::Error::from)?;
            let row = zbus::zvariant::Structure::from((
                9_i32,
                HashMap::from([("label".to_owned(), label)]),
                Vec::<OwnedValue>::new(),
            ));
            let row = OwnedValue::try_from(Value::from(row)).map_err(zbus::Error::from)?;
            Ok((1, (parent, HashMap::new(), vec![row])))
        }

        fn event(&self, id: i32, action: &str, _data: Value<'_>, _timestamp: u32) {
            if id == 9 && action == "clicked" {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

// endregion: --- Tests
