//! D-Bus notification server using zbus blocking API.

use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use log::info;
use zbus::blocking::Connection;
use zbus::interface;
use zbus::object_server::SignalEmitter;

use crate::services::bus_name::{self, Claim};

/// Bus name of the notification service.
pub const NOTIFICATION_BUS_NAME: &str = "org.freedesktop.Notifications";

/// Object path of the notification service.
pub const NOTIFICATION_PATH: &str = "/org/freedesktop/Notifications";

/// Maximum time the scheduler waits before it checks for state changes.
const SCHEDULER_MAX_WAIT: Duration = Duration::from_millis(50);

/// Notification server implementing org.freedesktop.Notifications.
pub struct NotificationServer {
    conn: Connection,
    coordinator: Arc<Mutex<crate::services::notification_state::NotificationCoordinator>>,
}

/// D-Bus interface state. It does not own the connection.
struct NotificationInterface {
    coordinator: Arc<Mutex<crate::services::notification_state::NotificationCoordinator>>,
}

#[interface(name = "org.freedesktop.Notifications")]
impl NotificationInterface {
    fn get_capabilities(&self) -> Vec<String> {
        vec!["body".to_string()]
    }

    #[zbus(out_args("id"))]
    #[expect(
        clippy::too_many_arguments,
        reason = "org.freedesktop.Notifications defines Notify with eight arguments"
    )]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        body: &str,
        _actions: Vec<&str>,
        hints: std::collections::HashMap<String, zbus::zvariant::Value<'_>>,
        expire_timeout: i32,
    ) -> u32 {
        use crate::domain::{Notification, NotificationId};

        let deadline = (expire_timeout > 0)
            .then(|| Instant::now() + Duration::from_millis(expire_timeout as u64));
        let mut coord = self
            .coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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
        let mut notif = Notification::new(id.clone(), app_name, summary, body);
        if let Some(entry) = desktop_entry_hint(&hints) {
            notif = notif.with_desktop_entry(entry);
        }
        coord.state_mut().upsert(id.clone(), notif);
        if let Some(deadline) = deadline {
            coord.state_mut().set_expiry(&id, deadline);
        }
        id.serial()
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    async fn close_notification(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: u32,
    ) {
        let closed = {
            let mut coord = self
                .coordinator
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            coord
                .state()
                .find_by_serial(id)
                .map(|nid| {
                    coord.state_mut().close(
                        &nid,
                        crate::services::notification_state::CloseReason::DismissedByServer,
                    )
                })
                .unwrap_or(false)
        };
        if closed {
            let _ = emitter.notification_closed(id, 3).await;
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

    #[zbus(signal)]
    async fn notification_closed(
        emitter: SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;
}

impl NotificationServer {
    /// Create a new notification server sharing an existing coordinator.
    ///
    /// The server asks for [`NOTIFICATION_BUS_NAME`] and serves from the
    /// moment it owns the name. When another program owns the name, the
    /// server waits for it: see [`Self::claim`].
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    pub fn from_coordinator(
        coordinator: Arc<Mutex<crate::services::notification_state::NotificationCoordinator>>,
    ) -> zbus::Result<Self> {
        let conn = Connection::session()?;
        let interface = NotificationInterface {
            coordinator: coordinator.clone(),
        };
        conn.object_server().at(NOTIFICATION_PATH, interface)?;
        bus_name::claim(&conn, NOTIFICATION_BUS_NAME)?;
        Ok(Self { conn, coordinator })
    }

    /// Whether the server owns its bus name, or still waits for it.
    pub fn claim(&self) -> zbus::Result<Claim> {
        bus_name::claim(&self.conn, NOTIFICATION_BUS_NAME)
    }

    /// Access the coordinator (for testing).
    #[cfg(test)]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    pub fn coordinator(
        &self,
    ) -> crate::Result<
        std::sync::MutexGuard<'_, crate::services::notification_state::NotificationCoordinator>,
    > {
        self.coordinator
            .lock()
            .map_err(crate::Error::custom_from_err)
    }

    /// The earliest active expiry deadline.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    pub fn next_expiry(&self) -> Option<Instant> {
        self.coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .state()
            .next_expiry()
    }

    /// Expire due notifications and emit their close signals.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    pub fn expire_due(&self, now: Instant) -> Vec<u32> {
        let expired = {
            let mut coord = self
                .coordinator
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            coord.state_mut().expire_due(now)
        };
        let mut serials = Vec::with_capacity(expired.len());
        for notification in expired {
            let _ = self.conn.emit_signal(
                None::<()>,
                NOTIFICATION_PATH,
                "org.freedesktop.Notifications",
                "NotificationClosed",
                &(notification.serial, 1u32),
            );
            serials.push(notification.serial);
        }
        serials
    }

    /// Run the single expiry scheduler until shutdown is requested.
    ///
    /// `on_claim` hears how the claim on the bus name stands: once at the
    /// start, and once more when a name the server waited for arrives.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    pub fn run_scheduler(
        self,
        shutdown: mpsc::Receiver<()>,
        mut on_claim: impl FnMut(Claim),
    ) -> zbus::Result<()> {
        let server = self;
        let mut claim = server.claim()?;
        if claim == Claim::Waiting {
            info!(
                "another program owns {NOTIFICATION_BUS_NAME} and shows notifications; \
                 rshell takes over when it exits"
            );
        }
        on_claim(claim);
        loop {
            let now = Instant::now();
            let timeout = server
                .next_expiry()
                .map(|deadline| deadline.saturating_duration_since(now))
                .unwrap_or(SCHEDULER_MAX_WAIT)
                .min(SCHEDULER_MAX_WAIT);
            match shutdown.recv_timeout(timeout) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if claim == Claim::Waiting && matches!(server.claim(), Ok(Claim::Owned)) {
                        claim = Claim::Owned;
                        info!("rshell now owns {NOTIFICATION_BUS_NAME} and shows notifications");
                        on_claim(claim);
                    }
                    server.expire_due(Instant::now());
                }
            }
        }
        Ok(())
    }
}

impl Drop for NotificationServer {
    fn drop(&mut self) {
        let _ = self.conn.release_name(NOTIFICATION_BUS_NAME);
    }
}

// region:    --- Support

/// The sender's desktop entry from the `desktop-entry` hint. A hint that is
/// empty or not a string is ignored, as the specification lets a server
/// ignore any hint.
fn desktop_entry_hint<'a>(
    hints: &'a std::collections::HashMap<String, zbus::zvariant::Value<'_>>,
) -> Option<&'a str> {
    hints
        .get("desktop-entry")
        .and_then(|value| <&str>::try_from(value).ok())
        .filter(|entry| !entry.is_empty())
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::domain::NotificationId;
    use crate::services::notification_state::{
        CloseReason, NotificationCoordinator, NotificationServerState,
    };

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    fn test_services_dbus_notification_notify_round_trip_on_private_bus() -> Result<()> {
        // -- Setup & Fixtures
        let _guard = NOTIFICATION_TEST_LOCK
            .lock()
            .map_err(|err| err.to_string())?;
        let server = NotificationServer::from_coordinator(Arc::default())?;
        let conn = Connection::session()?;
        let proxy = zbus::blocking::Proxy::new(
            &conn,
            NOTIFICATION_BUS_NAME,
            NOTIFICATION_PATH,
            "org.freedesktop.Notifications",
        )?;

        // -- Exec & Check
        // Call Notify via proxy
        let id: u32 = proxy.call(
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
        )?;
        assert!(id > 0, "id should be > 0");
        // Known-ID replacement
        let id2: u32 = proxy.call(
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
        )?;
        assert_eq!(id2, id, "replacement should return same id");
        // Close
        let _: () = proxy.call("CloseNotification", &(id,))?;
        // Verify coordinator state
        let coord = server.coordinator()?;
        let tracked = coord.state().tracked(&NotificationId::new("app", id));
        assert!(tracked.is_some());
        assert_eq!(
            tracked.ok_or("Should track the notification")?.close_reason,
            Some(CloseReason::DismissedByServer)
        );

        Ok(())
    }

    #[test]
    fn test_services_dbus_notification_desktop_entry_hint_ignores_empty_and_non_string()
    -> Result<()> {
        // -- Setup & Fixtures
        let hints = |value: zbus::zvariant::Value<'static>| {
            std::collections::HashMap::from([("desktop-entry".to_owned(), value)])
        };
        let named = hints("org.test.Editor".into());
        let empty = hints("".into());
        let number = hints(7u32.into());

        // -- Exec & Check
        assert_eq!(desktop_entry_hint(&named), Some("org.test.Editor"));
        assert_eq!(desktop_entry_hint(&empty), None);
        assert_eq!(desktop_entry_hint(&number), None);
        assert_eq!(desktop_entry_hint(&std::collections::HashMap::new()), None);

        Ok(())
    }

    #[test]
    fn test_services_dbus_notification_upsert_replacement_resets_expiry_deadline() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = NotificationServerState::default();
        let id = NotificationId::new("app", 1);
        state.upsert(
            id.clone(),
            crate::domain::Notification::new(id.clone(), "App", "First", ""),
        );
        let first_version = state
            .tracked(&id)
            .ok_or("Should track the notification")?
            .version;
        let first_deadline = Instant::now() + Duration::from_secs(1);
        assert!(state.set_expiry(&id, first_deadline));
        assert_eq!(state.next_expiry(), Some(first_deadline));

        // -- Exec
        state.upsert(
            id.clone(),
            crate::domain::Notification::new(id.clone(), "App", "Second", ""),
        );

        // -- Check
        let replaced = state
            .tracked(&id)
            .ok_or("Should track the replaced notification")?;
        assert_ne!(replaced.version, first_version);
        assert_eq!(replaced.expiry, None);
        assert_eq!(state.next_expiry(), None);

        let second_deadline = Instant::now() + Duration::from_secs(2);
        assert!(state.set_expiry(&id, second_deadline));
        assert_eq!(state.next_expiry(), Some(second_deadline));
        assert!(state.expire_due(first_deadline).is_empty());
        assert_eq!(
            state
                .tracked(&id)
                .ok_or("Should track the notification")?
                .close_reason,
            None
        );

        let expired = state.expire_due(second_deadline);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].id, id);
        assert_eq!(
            expired[0].version,
            state
                .tracked(&id)
                .ok_or("Should track the expired notification")?
                .version
        );
        assert_eq!(
            state
                .tracked(&id)
                .ok_or("Should track the expired notification")?
                .close_reason,
            Some(CloseReason::Expired)
        );

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    fn test_services_dbus_notification_run_scheduler_replacement_expiry_and_shutdown_release_name()
    -> Result<()> {
        // -- Setup & Fixtures
        let _guard = NOTIFICATION_TEST_LOCK
            .lock()
            .map_err(|err| err.to_string())?;
        let coordinator = Arc::new(Mutex::new(NotificationCoordinator::default()));
        let worker_coordinator = coordinator.clone();
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let handle = std::thread::Builder::new().spawn(move || {
            let server = NotificationServer::from_coordinator(worker_coordinator)?;
            server.run_scheduler(shutdown_rx, |_| ())
        })?;

        let client = Connection::session()?;
        let bus = zbus::blocking::Proxy::new(
            &client,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )?;
        let name_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let has_owner: bool = bus.call("NameHasOwner", &(NOTIFICATION_BUS_NAME,))?;
            if has_owner {
                break;
            }
            assert!(
                Instant::now() < name_deadline,
                "notification service did not claim its bus name"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let proxy = zbus::blocking::Proxy::new(
            &client,
            NOTIFICATION_BUS_NAME,
            NOTIFICATION_PATH,
            "org.freedesktop.Notifications",
        )?;
        let mut signals = proxy.receive_signal("NotificationClosed")?;
        let (signal_tx, signal_rx) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            let result = (|| -> crate::Result<(u32, u32)> {
                let message = signals
                    .next()
                    .ok_or("notification close signal stream ended")?;
                Ok(message.body().deserialize::<(u32, u32)>()?)
            })();
            let _ = signal_tx.send(result);
        })?;

        // -- Exec & Check
        let id: u32 = proxy.call(
            "Notify",
            &(
                "app",
                0u32,
                "",
                "First",
                "Body",
                Vec::<&str>::new(),
                std::collections::HashMap::<String, zbus::zvariant::Value>::new(),
                200i32,
            ),
        )?;
        assert!(id > 0);
        std::thread::sleep(Duration::from_millis(50));
        let replacement_at = Instant::now();
        let replaced_id: u32 = proxy.call(
            "Notify",
            &(
                "app",
                id,
                "",
                "Second",
                "Body",
                Vec::<&str>::new(),
                std::collections::HashMap::<String, zbus::zvariant::Value>::new(),
                600i32,
            ),
        )?;
        assert_eq!(replaced_id, id);

        let (closed_id, reason) = signal_rx.recv_timeout(Duration::from_secs(2))??;
        assert_eq!(closed_id, id);
        assert_eq!(reason, 1);
        assert!(
            replacement_at.elapsed() >= Duration::from_millis(400),
            "the replacement deadline did not replace the original deadline"
        );

        {
            let coord = coordinator.lock().map_err(|err| err.to_string())?;
            let tracked = coord
                .state()
                .tracked(&NotificationId::new("app", id))
                .ok_or("Should track the notification")?;
            assert_eq!(tracked.close_reason, Some(CloseReason::Expired));
            assert_eq!(tracked.version, 2);
        }

        shutdown_tx.send(())?;
        handle
            .join()
            .map_err(|_| "Should join the notification worker")??;
        let has_owner: bool = bus.call("NameHasOwner", &(NOTIFICATION_BUS_NAME,))?;
        assert!(!has_owner, "notification bus name was not released");

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    fn test_services_dbus_notification_from_coordinator_second_server_leaves_the_name_with_the_first()
    -> Result<()> {
        // -- Setup & Fixtures
        let _guard = NOTIFICATION_TEST_LOCK
            .lock()
            .map_err(|err| err.to_string())?;
        let first = NotificationServer::from_coordinator(Arc::default())?;
        let client = Connection::session()?;
        let owner = || name_owner(&client);
        let first_owner = owner()?;

        // -- Exec
        // A second shell starts beside the first, as a test mode does, and
        // then exits.
        let second = NotificationServer::from_coordinator(Arc::default())?;
        let second_claim = second.claim()?;
        let owner_beside_second = owner()?;
        drop(second);
        let owner_after_second = owner()?;

        // -- Check
        assert_eq!(
            second_claim,
            Claim::Waiting,
            "Should make the second server wait for the name"
        );
        assert_eq!(first.claim()?, Claim::Owned);
        assert_eq!(owner_beside_second, first_owner);
        assert_eq!(owner_after_second, first_owner);

        drop(first);

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    fn test_services_dbus_notification_run_scheduler_waiting_server_takes_the_name_when_the_owner_exits()
    -> Result<()> {
        // -- Setup & Fixtures
        let _guard = NOTIFICATION_TEST_LOCK
            .lock()
            .map_err(|err| err.to_string())?;
        let first = NotificationServer::from_coordinator(Arc::default())?;
        let coordinator = Arc::new(Mutex::new(NotificationCoordinator::default()));
        // The new shell starts while the old one still owns the name.
        let second = NotificationServer::from_coordinator(coordinator.clone())?;
        let second_name = second
            .conn
            .unique_name()
            .ok_or("Should have a unique name on the bus")?
            .to_string();
        let (claim_tx, claim_rx) = mpsc::channel();
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let handle = std::thread::Builder::new().spawn(move || {
            second.run_scheduler(shutdown_rx, move |claim| {
                let _ = claim_tx.send(claim);
            })
        })?;
        let claim_beside_first = claim_rx.recv_timeout(Duration::from_secs(2))?;
        let client = Connection::session()?;

        // -- Exec
        // The old shell exits.
        drop(first);
        let claim_after_first = claim_rx.recv_timeout(Duration::from_secs(1))?;

        // -- Check
        assert_eq!(claim_beside_first, Claim::Waiting);
        assert_eq!(claim_after_first, Claim::Owned);
        assert_eq!(name_owner(&client)?, second_name);

        // A notification sent to the name now reaches the second server.
        let proxy = zbus::blocking::Proxy::new(
            &client,
            NOTIFICATION_BUS_NAME,
            NOTIFICATION_PATH,
            "org.freedesktop.Notifications",
        )?;
        let id: u32 = proxy.call(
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
        )?;
        assert!(
            coordinator
                .lock()
                .map_err(|err| err.to_string())?
                .state()
                .tracked(&NotificationId::new("app", id))
                .is_some(),
            "Should track the notification in the second server"
        );

        // The name arrives once, so the scheduler reports nothing more.
        assert!(claim_rx.try_recv().is_err());

        shutdown_tx.send(())?;
        handle
            .join()
            .map_err(|_| "Should join the notification worker")??;

        Ok(())
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    fn test_services_dbus_notification_from_coordinator_takes_the_name_from_an_owner_that_allows_it()
    -> Result<()> {
        // -- Setup & Fixtures
        let _guard = NOTIFICATION_TEST_LOCK
            .lock()
            .map_err(|err| err.to_string())?;
        let replaceable = Connection::session()?;
        replaceable.request_name_with_flags(
            NOTIFICATION_BUS_NAME,
            zbus::fdo::RequestNameFlags::AllowReplacement | zbus::fdo::RequestNameFlags::DoNotQueue,
        )?;
        let client = Connection::session()?;
        let replaceable_owner = name_owner(&client)?;

        // -- Exec
        let server = NotificationServer::from_coordinator(Arc::default())?;
        let owner_beside_server = name_owner(&client)?;

        // -- Check
        let server_name = server
            .conn
            .unique_name()
            .ok_or("Should have a unique name on the bus")?;
        assert_eq!(server.claim()?, Claim::Owned);
        assert_ne!(owner_beside_server, replaceable_owner);
        assert_eq!(owner_beside_server, server_name.as_str());

        drop(server);

        Ok(())
    }

    // -- Test Support

    static NOTIFICATION_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// The unique name of the connection that owns [`NOTIFICATION_BUS_NAME`].
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    fn name_owner(client: &Connection) -> Result<String> {
        let bus = zbus::blocking::Proxy::new(
            client,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )?;
        Ok(bus.call("GetNameOwner", &(NOTIFICATION_BUS_NAME,))?)
    }
}

// endregion: --- Tests
