//! StatusNotifierWatcher service for the system tray.
//!
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use zbus::zvariant::{ObjectPath, OwnedValue};

use zbus::blocking::Connection;
use zbus::zvariant::Value;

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
    pub category: String,
    pub title: String,
    pub status: String,
    pub icon_name: String,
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
pub type Registry = Arc<Mutex<BTreeMap<TrayItemIdentity, NotifierItem>>>;

/// The watcher interface served at the StatusNotifierWatcher path.
pub struct WatcherInterface {
    registry: Registry,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl WatcherInterface {
    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.registry
            .lock()
            .unwrap()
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
            let identity = item.identity();
            self.registry.lock().unwrap().insert(identity, item);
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
pub fn read_item(service: &str) -> Option<NotifierItem> {
    let conn = Connection::session().ok()?;
    read_item_with(&conn, service)
}

/// Read one StatusNotifierItem using an existing connection.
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
        category: string("Category"),
        title: string("Title"),
        status,
        icon_name,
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
    owns_service: bool,
}

impl StatusNotifier {
    /// Register the watcher service and start tracking items.
    pub fn register() -> zbus::Result<Self> {
        let conn = zbus::blocking::connection::Builder::session()?
            .method_timeout(std::time::Duration::from_millis(750))
            .build()?;
        let registry: Registry = Arc::new(Mutex::new(BTreeMap::new()));
        let interface = WatcherInterface {
            registry: registry.clone(),
        };
        conn.object_server().at(WATCHER_PATH, interface)?;
        let owns_service = conn.request_name(WATCHER_BUS_NAME).is_ok();
        let notifier = Self {
            conn,
            registry,
            owns_service,
        };
        notifier.scan_items();
        Ok(notifier)
    }

    /// Scan the bus for known StatusNotifierItem services.
    pub fn scan_items(&self) {
        let Ok(proxy) = zbus::blocking::Proxy::new(
            &self.conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        ) else {
            return;
        };
        let Ok(names) = proxy.call::<_, _, Vec<String>>("ListNames", &()) else {
            return;
        };
        let mut identities: std::collections::BTreeSet<_> =
            self.registry.lock().unwrap().keys().cloned().collect();
        for name in &names {
            if name.starts_with(ITEM_PREFIX)
                || name.starts_with("org.freedesktop.StatusNotifierItem-")
            {
                identities.insert(TrayItemIdentity::new(name, ITEM_PATH));
            }
        }
        let active: std::collections::HashSet<_> = names.iter().collect();
        let items: Vec<_> = identities
            .into_iter()
            .filter(|id| active.contains(&id.bus_name))
            .filter_map(|id| {
                read_item_with(&self.conn, &format!("{}{}", id.bus_name, id.object_path))
            })
            .collect();
        let mut registry = self.registry.lock().unwrap();
        registry.retain(|id, _| active.contains(&id.bus_name));
        for item in items {
            registry.insert(item.identity(), item);
        }
    }

    /// Confirmed tray entries.
    pub fn items(&self) -> Vec<NotifierItem> {
        self.registry.lock().unwrap().values().cloned().collect()
    }

    /// Whether the watcher service owns its bus name.
    pub fn owns_service(&self) -> bool {
        self.owns_service
    }

    pub fn menu(&self, identity: &TrayItemIdentity, parent: i32) -> Result<Vec<MenuItem>, String> {
        let item = self
            .registry
            .lock()
            .unwrap()
            .get(identity)
            .cloned()
            .ok_or("Tray item disappeared")?;
        let Some(path) = item.menu_path else {
            let proxy = zbus::blocking::Proxy::new(
                &self.conn,
                identity.bus_name.as_str(),
                identity.object_path.as_str(),
                "org.kde.StatusNotifierItem",
            )
            .map_err(|e| e.to_string())?;
            proxy
                .call::<_, _, ()>("ContextMenu", &(0_i32, 0_i32))
                .map_err(|e| e.to_string())?;
            return Ok(Vec::new());
        };
        let proxy = menu_proxy(&self.conn, identity, &path)?;
        let _ = proxy.call::<_, _, bool>("AboutToShow", &(parent,));
        let (_, (_, _, children)): (u32, MenuLayout) = proxy
            .call("GetLayout", &(parent, 1_i32, Vec::<String>::new()))
            .map_err(|e| e.to_string())?;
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

    pub fn choose_menu(&self, identity: &TrayItemIdentity, id: i32) -> Result<(), String> {
        let path = self
            .registry
            .lock()
            .unwrap()
            .get(identity)
            .and_then(|item| item.menu_path.clone())
            .ok_or("Tray menu disappeared")?;
        menu_proxy(&self.conn, identity, &path)?
            .call("Event", &(id, "clicked", Value::new(0_i32), 0_u32))
            .map_err(|e| e.to_string())
    }

    /// Activate one tray item.
    ///
    /// The item owns the activation, so the call goes to the item service.
    pub fn activate(&self, identity: &TrayItemIdentity) -> Result<(), String> {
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

fn menu_proxy<'a>(
    conn: &Connection,
    identity: &'a TrayItemIdentity,
    path: &'a str,
) -> Result<zbus::blocking::Proxy<'a>, String> {
    zbus::blocking::Proxy::new(
        conn,
        identity.bus_name.as_str(),
        path,
        "com.canonical.dbusmenu",
    )
    .map_err(|e| e.to_string())
}

/// Activate one tray item on the session bus.
pub fn activate_item(bus_name: &str) -> Result<(), String> {
    let conn = Connection::session().map_err(|error| error.to_string())?;
    activate_item_with(&conn, bus_name)
}

/// Activate one tray item using an existing connection.
///
/// Newer items publish `Activate()` without arguments. Older items publish
/// `Activate(x, y)`. The call tries the new form first and falls back to the
/// old form when the item rejects it.
pub fn activate_item_with(conn: &Connection, service: &str) -> Result<(), String> {
    let (bus_name, object_path) = parse_service_and_path(service);
    let identity = TrayItemIdentity::new(bus_name, object_path);
    activate_item_with_identity(conn, &identity)
}

/// Activate one StatusNotifierItem using an explicit service and object path.
pub fn activate_item_with_identity(
    conn: &Connection,
    identity: &TrayItemIdentity,
) -> Result<(), String> {
    let proxy = zbus::blocking::Proxy::new(
        conn,
        identity.bus_name.as_str(),
        identity.object_path.as_str(),
        "org.kde.StatusNotifierItem",
    )
    .map_err(|error| error.to_string())?;
    match proxy.call::<_, _, ()>("Activate", &()) {
        Ok(()) => Ok(()),
        Err(first) => proxy
            .call::<_, _, ()>("Activate", &(0i32, 0i32))
            .map_err(|second| format!("{second} (first attempt: {first})")),
    }
}

/// Convert a notifier item into the shell tray entry shape.
pub fn to_tray_entry(item: &NotifierItem) -> crate::services::tray_dock_state::TrayEntry {
    let mut entry = crate::services::tray_dock_state::TrayEntry::with_identity(item.identity());
    if !item.title.is_empty() {
        entry.title = Some(item.title.clone());
    }
    if !item.icon_name.is_empty() {
        entry.icon = Some(item.icon_name.clone());
    }
    if !item.id.is_empty() {
        entry.tooltip = Some(item.id.clone());
    }
    entry.icon_path = item.icon_path.clone();
    entry.menu_only = item.menu_only;
    entry.visible = item.is_visible();
    entry
}

/// Read a string property from a raw value.
pub fn value_as_string(value: &Value<'_>) -> Option<String> {
    value.downcast_ref::<String>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_visibility_follows_status_and_title() {
        let item = NotifierItem {
            bus_name: "org.kde.StatusNotifierItem-1-1".to_owned(),
            object_path: "/StatusNotifierItem".to_owned(),
            id: "fixture".to_owned(),
            category: "ApplicationStatus".to_owned(),
            title: "Fixture".to_owned(),
            status: "Active".to_owned(),
            icon_name: "fixture-icon".to_owned(),
            menu_path: None,
            icon_path: None,
            pixmap: None,
            menu_only: false,
        };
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
    }

    #[test]
    fn item_maps_to_tray_entry() {
        let item = NotifierItem {
            bus_name: "org.kde.StatusNotifierItem-1-1".to_owned(),
            object_path: "/StatusNotifierItem".to_owned(),
            id: "fixture".to_owned(),
            category: "ApplicationStatus".to_owned(),
            title: "Fixture".to_owned(),
            status: "Active".to_owned(),
            icon_name: "fixture-icon".to_owned(),
            menu_path: None,
            icon_path: None,
            pixmap: None,
            menu_only: false,
        };
        let entry = to_tray_entry(&item);
        assert_eq!(entry.app_id, "org.kde.StatusNotifierItem-1-1");
        assert_eq!(entry.title.as_deref(), Some("Fixture"));
        assert_eq!(entry.icon.as_deref(), Some("fixture-icon"));
        assert!(entry.visible);
    }
}

#[cfg(test)]
mod dbus_tests {
    use super::*;
    use crate::services::tray_worker::{TrayCommand, TrayResult, TrayWorker};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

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

    struct FixtureMenu(Arc<AtomicUsize>);

    #[zbus::interface(name = "com.canonical.dbusmenu")]
    impl FixtureMenu {
        fn get_layout(
            &self,
            parent: i32,
            depth: i32,
            _properties: Vec<String>,
        ) -> (u32, MenuLayout) {
            assert_eq!(depth, 1);
            let row = zbus::zvariant::Structure::from((
                9_i32,
                HashMap::from([(
                    "label".to_owned(),
                    OwnedValue::try_from(Value::new("_Record")).unwrap(),
                )]),
                Vec::<OwnedValue>::new(),
            ));
            (
                1,
                (
                    parent,
                    HashMap::new(),
                    vec![OwnedValue::try_from(Value::from(row)).unwrap()],
                ),
            )
        }

        fn event(&self, id: i32, action: &str, _data: Value<'_>, _timestamp: u32) {
            if id == 9 && action == "clicked" {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    fn tray_menu_loads_and_dispatches_to_the_item() {
        let name = format!("org.kde.StatusNotifierItem-{}-7", std::process::id());
        let events = Arc::new(AtomicUsize::new(0));
        let _item = zbus::blocking::connection::Builder::session()
            .unwrap()
            .name(name.clone())
            .unwrap()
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
            )
            .unwrap()
            .serve_at("/MenuBar", FixtureMenu(events.clone()))
            .unwrap()
            .build()
            .unwrap();
        let notifier = StatusNotifier::register().unwrap();
        let identity = TrayItemIdentity::new(name, ITEM_PATH);
        let menu = notifier.menu(&identity, 0).unwrap();
        assert_eq!(menu.len(), 1);
        assert_eq!(menu[0].label, "Record");
        notifier.choose_menu(&identity, menu[0].id).unwrap();
        assert_eq!(events.load(Ordering::SeqCst), 1);
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    fn private_bus_registers_watcher_and_finds_item() {
        let item_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        let activate_calls = Arc::new(AtomicUsize::new(0));
        let item_conn = zbus::blocking::connection::Builder::session()
            .expect("session bus")
            .name(item_name.clone())
            .expect("request item name")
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
            )
            .expect("serve fixture item")
            .build()
            .expect("build fixture item connection");

        let watcher = StatusNotifier::register().expect("register watcher");
        assert!(watcher.owns_service(), "watcher should own its bus name");

        // The item registered after the watcher started, so scan again.
        watcher.scan_items();
        let items = watcher.items();
        let found = items
            .iter()
            .find(|item| item.bus_name == item_name)
            .expect("fixture item");
        assert_eq!(found.id, "fixture");
        assert_eq!(found.title, "Fixture Tray");
        assert_eq!(found.status, "Active");
        assert_eq!(found.icon_name, "fixture-icon");
        assert_eq!(found.menu_path.as_deref(), Some("/MenuBar"));
        assert!(found.is_visible());

        // The activation reaches the item service.
        watcher
            .activate(&found.identity())
            .expect("activate the tray item");
        assert_eq!(activate_calls.load(Ordering::SeqCst), 1);

        // The watcher service must be visible on the bus.
        let client = zbus::blocking::Connection::session().expect("client");
        let bus = zbus::blocking::Proxy::new(
            &client,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .expect("bus proxy");
        let names: Vec<String> = bus.call("ListNames", &()).expect("list names");
        assert!(
            names.contains(&WATCHER_BUS_NAME.to_owned()),
            "watcher name missing: {names:?}"
        );

        // The watcher must publish its registered item list.
        let proxy = zbus::blocking::Proxy::new(
            &client,
            WATCHER_BUS_NAME,
            WATCHER_PATH,
            "org.freedesktop.DBus.Properties",
        )
        .expect("watcher proxy");
        let value: zbus::zvariant::OwnedValue = proxy
            .call(
                "Get",
                &(
                    "org.kde.StatusNotifierWatcher",
                    "RegisteredStatusNotifierItems",
                ),
            )
            .expect("registered items");
        let listed: Vec<String> = match &*value {
            Value::Array(items) => items
                .iter()
                .filter_map(|item| item.downcast_ref::<String>().ok())
                .collect(),
            _ => Vec::new(),
        };
        assert!(listed.contains(&item_name), "watcher list: {listed:?}");

        drop(item_conn);
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    fn private_bus_registers_custom_item_path_and_activates() {
        let worker = TrayWorker::spawn().expect("spawn tray worker");
        assert!(matches!(
            worker.result_rx.recv_timeout(Duration::from_secs(5)),
            Ok(TrayResult::Registered { owns_service: true })
        ));
        let item_name = format!("org.kde.StatusNotifierItem-{}-2", std::process::id());
        let activate_calls = Arc::new(AtomicUsize::new(0));
        let item_conn = zbus::blocking::connection::Builder::session()
            .expect("session bus")
            .name(item_name.clone())
            .expect("request item name")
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
            )
            .expect("serve fixture item")
            .build()
            .expect("build fixture item connection");
        let sender = item_conn
            .unique_name()
            .expect("item unique name")
            .as_str()
            .to_owned();

        let watcher_proxy = zbus::blocking::Proxy::new(
            &item_conn,
            WATCHER_BUS_NAME,
            WATCHER_PATH,
            "org.kde.StatusNotifierWatcher",
        )
        .expect("watcher proxy");
        watcher_proxy
            .call::<_, _, ()>("RegisterStatusNotifierItem", &("/CustomItem",))
            .expect("register custom item");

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
            .send(TrayCommand::Activate(identity.clone()))
            .expect("send tray activation");
        let activated = loop {
            match worker
                .result_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("wait for tray activation")
            {
                TrayResult::Activated(identity) => break identity,
                TrayResult::ActivateFailed(identity, error) => {
                    panic!("activate {identity:?}: {error}");
                }
                _ => {}
            }
        };
        assert_eq!(activated, identity);
        assert_eq!(activate_calls.load(Ordering::SeqCst), 1);

        drop(item_conn);
    }
}
