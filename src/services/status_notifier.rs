//! StatusNotifierWatcher service for the system tray.
//!
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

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
    /// The object path of the item menu, when the item publishes one.
    pub menu_path: Option<String>,
}

impl NotifierItem {
    pub fn is_visible(&self) -> bool {
        !self.title.is_empty() && self.status != "Passive"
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
    let id = property_string(&proxy, "Id").unwrap_or_default();
    let category = property_string(&proxy, "Category").unwrap_or_default();
    let title = property_string(&proxy, "Title").unwrap_or_default();
    let status = property_string(&proxy, "Status").unwrap_or_default();
    let icon_name = property_string(&proxy, "IconName").unwrap_or_default();
    let menu_path = property_string(&proxy, "Menu").filter(|path| !path.is_empty());
    Some(NotifierItem {
        bus_name: bus_name.to_owned(),
        object_path: object_path.to_owned(),
        id,
        category,
        title,
        status,
        icon_name,
        menu_path,
    })
}

fn property_string(proxy: &zbus::blocking::Proxy<'_>, name: &str) -> Option<String> {
    let value: zbus::zvariant::OwnedValue = proxy
        .call("Get", &("org.kde.StatusNotifierItem", name))
        .ok()?;
    value.downcast_ref::<String>().ok()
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
        let conn = Connection::session()?;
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
        for name in names {
            if !name.starts_with(ITEM_PREFIX) {
                continue;
            }
            if let Some(item) = read_item_with(&self.conn, &name) {
                let identity = item.identity();
                self.registry.lock().unwrap().insert(identity, item);
            }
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

    /// Activate one tray item.
    ///
    /// The item owns the activation, so the call goes to the item service.
    pub fn activate(&self, identity: &TrayItemIdentity) -> Result<(), String> {
        activate_item_with_identity(&self.conn, identity)
    }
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
        assert!(!untitled.is_visible());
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
                    if let Some(item) = items.iter().find(|item| item.object_path == "/CustomItem")
                    {
                        break to_tray_entry(item).identity();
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
