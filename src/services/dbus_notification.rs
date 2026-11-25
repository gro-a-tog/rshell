//! D-Bus notification server using zbus blocking API.
//!
#![allow(dead_code)]

use zbus::blocking::Connection;

/// Notification server implementing org.freedesktop.Notifications.
pub struct NotificationServer {
    conn: Connection,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationServer {
    fn get_capabilities(&self) -> Vec<String> {
        vec!["body".to_string(), "actions".to_string()]
    }

    #[allow(clippy::too_many_arguments)]
    #[zbus(out_args("id"))]
    fn notify(
        &self,
        _app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        _summary: &str,
        _body: &str,
        _actions: Vec<&str>,
        _hints: std::collections::HashMap<String, zbus::zvariant::Value<'_>>,
        _expire_timeout: i32,
    ) -> u32 {
        if replaces_id != 0 { replaces_id } else { 1 }
    }

    fn close_notification(&self, _id: u32) {}

    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "rshell".to_string(),
            "rshell".to_string(),
            "0.1".to_string(),
            "1.2".to_string(),
        )
    }
}

impl NotificationServer {
    /// Create a new notification server on the session bus.
    pub fn new() -> zbus::Result<Self> {
        // Create connection first
        let conn = Connection::session()?;
        // Register interface on the connection's object server
        conn.object_server().at(
            "/org/freedesktop/Notifications",
            NotificationServer { conn: conn.clone() },
        )?;
        conn.request_name("org.freedesktop.Notifications")?;
        Ok(Self { conn })
    }
}
