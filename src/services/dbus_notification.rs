//! D-Bus notification server using zbus blocking API.
//!
#![allow(dead_code)]

use zbus::blocking::Connection;

/// Notification server implementing org.freedesktop.Notifications.
pub struct NotificationServer {
    conn: Connection,
    coordinator: std::sync::Arc<
        std::sync::Mutex<crate::services::notification_state::NotificationCoordinator>,
    >,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationServer {
    fn get_capabilities(&self) -> Vec<String> {
        vec!["body".to_string()]
    }

    #[zbus(out_args("id"))]
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<&str>,
        _hints: std::collections::HashMap<String, zbus::zvariant::Value<'_>>,
        expire_timeout: i32,
    ) -> u32 {
        use crate::domain::{Notification, NotificationId, Urgency};
        let mut coord = self.coordinator.lock().unwrap();
        let id = if replaces_id != 0 {
            // Replace only valid outstanding IDs.
            match coord.state().find_by_serial(replaces_id) {
                Some(existing) => existing,
                None => {
                    let serial = coord.state_mut().allocate_serial();
                    NotificationId::new(app_name, serial)
                }
            }
        } else {
            let serial = coord.state_mut().allocate_serial();
            NotificationId::new(app_name, serial)
        };
        let notif = Notification::new(id.clone(), app_name, summary, body, Urgency::Normal);
        coord.state_mut().upsert(id.clone(), notif);
        let _ = coord
            .state_mut()
            .set_actions(&id, actions.iter().map(|s| s.to_string()).collect());
        let serial = id.serial();
        let token = coord.state_mut().register_expiry(serial);
        drop(coord);

        // Expiry: one close signal after timeout, cancellable on replacement.
        if expire_timeout > 0 {
            let coordinator = self.coordinator.clone();
            let conn = self.conn.clone();
            let duration = std::time::Duration::from_millis(expire_timeout as u64);
            std::thread::spawn(move || {
                std::thread::sleep(duration);
                if token.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let mut coord = coordinator.lock().unwrap();
                if token.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let found = coord.state().find_by_serial(serial);
                if let Some(nid) = found
                    && coord.state_mut().close(
                        &nid,
                        crate::services::notification_state::CloseReason::Expired,
                    )
                {
                    let _ = conn.emit_signal(
                        None::<()>,
                        "/org/freedesktop/Notifications",
                        "org.freedesktop.Notifications",
                        "NotificationClosed",
                        &(serial, 1u32),
                    );
                }
            });
        }
        serial
    }

    fn close_notification(&self, id: u32) {
        let mut coord = self.coordinator.lock().unwrap();
        if let Some(nid) = coord.state().find_by_serial(id) {
            let closed = coord.state_mut().close(
                &nid,
                crate::services::notification_state::CloseReason::DismissedByUser,
            );
            if closed {
                let _ = self.conn.emit_signal(
                    None::<()>,
                    "/org/freedesktop/Notifications",
                    "org.freedesktop.Notifications",
                    "NotificationClosed",
                    &(id, 2u32),
                );
            }
        }
    }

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
    /// Create a new notification server sharing an existing coordinator.
    pub fn with_coordinator(
        coordinator: std::sync::Arc<
            std::sync::Mutex<crate::services::notification_state::NotificationCoordinator>,
        >,
    ) -> zbus::Result<Self> {
        let conn = Connection::session()?;
        let server = NotificationServer {
            conn: conn.clone(),
            coordinator: coordinator.clone(),
        };
        conn.object_server()
            .at("/org/freedesktop/Notifications", server)?;
        conn.request_name("org.freedesktop.Notifications")?;
        Ok(NotificationServer { conn, coordinator })
    }

    /// Create a new notification server on the session bus.
    pub fn new() -> zbus::Result<Self> {
        Self::with_coordinator(std::sync::Arc::new(std::sync::Mutex::new(
            crate::services::notification_state::NotificationCoordinator::new(),
        )))
    }

    /// Access the coordinator (for testing).
    pub fn coordinator(
        &self,
    ) -> std::sync::MutexGuard<'_, crate::services::notification_state::NotificationCoordinator>
    {
        self.coordinator.lock().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires dbus-run-session"]
    fn notify_round_trip_private_bus() {
        let server = NotificationServer::new().expect("server");
        let conn = Connection::session().expect("client conn");
        // Call Notify via proxy
        let proxy = zbus::blocking::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .expect("proxy");
        let id: u32 = proxy
            .call(
                "Notify",
                &(
                    "app",
                    0u32,
                    "",
                    "Summary",
                    "Body",
                    Vec::<&str>::new(),
                    std::collections::HashMap::<String, zbus::zvariant::Value>::new(),
                    -1i32,
                ),
            )
            .expect("notify");
        assert!(id > 0, "id should be > 0");
        // Known-ID replacement
        let id2: u32 = proxy
            .call(
                "Notify",
                &(
                    "app",
                    id,
                    "",
                    "Summary2",
                    "Body2",
                    Vec::<&str>::new(),
                    std::collections::HashMap::<String, zbus::zvariant::Value>::new(),
                    -1i32,
                ),
            )
            .expect("notify replace");
        assert_eq!(id2, id, "replacement should return same id");
        // Close
        let _: () = proxy.call("CloseNotification", &(id,)).expect("close");
        // Verify coordinator state
        let coord = server.coordinator();
        let tracked = coord
            .state()
            .tracked(&crate::domain::NotificationId::new("app", id));
        assert!(tracked.is_some());
        assert_eq!(
            tracked.unwrap().close_reason,
            Some(crate::services::notification_state::CloseReason::DismissedByUser)
        );
    }
}
