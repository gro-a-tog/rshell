//! D-Bus notification server using zbus blocking API.

use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use zbus::blocking::Connection;
use zbus::object_server::SignalEmitter;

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

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationInterface {
    fn get_capabilities(&self) -> Vec<String> {
        vec!["body".to_string()]
    }

    #[zbus(out_args("id"))]
    #[expect(
        clippy::too_many_arguments,
        reason = "org.freedesktop.Notifications defines Notify with eight arguments"
    )]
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
        let notif = Notification::new(id.clone(), app_name, summary, body);
        coord.state_mut().upsert(id.clone(), notif);
        let _ = coord
            .state_mut()
            .set_actions(&id, actions.iter().map(|s| s.to_string()).collect());
        if let Some(deadline) = deadline {
            coord.state_mut().set_expiry(&id, deadline);
        }
        id.serial()
    }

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
    pub fn with_coordinator(
        coordinator: Arc<Mutex<crate::services::notification_state::NotificationCoordinator>>,
    ) -> zbus::Result<Self> {
        let conn = Connection::session()?;
        let interface = NotificationInterface {
            coordinator: coordinator.clone(),
        };
        conn.object_server().at(NOTIFICATION_PATH, interface)?;
        conn.request_name(NOTIFICATION_BUS_NAME)?;
        Ok(Self { conn, coordinator })
    }

    /// Create a new notification server on the session bus.
    #[cfg(test)]
    pub fn new() -> zbus::Result<Self> {
        Self::with_coordinator(Arc::new(Mutex::new(
            crate::services::notification_state::NotificationCoordinator::new(),
        )))
    }

    /// Access the coordinator (for testing).
    #[cfg(test)]
    pub fn coordinator(
        &self,
    ) -> std::sync::MutexGuard<'_, crate::services::notification_state::NotificationCoordinator>
    {
        self.coordinator.lock().unwrap()
    }

    /// The earliest active expiry deadline.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .state()
            .next_expiry()
    }

    /// Expire due notifications and emit their close signals.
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
    pub fn run_scheduler(self, shutdown: mpsc::Receiver<()>) -> zbus::Result<()> {
        let server = self;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::NotificationId;
    use crate::services::notification_state::{
        CloseReason, NotificationCoordinator, NotificationServerState,
    };

    static NOTIFICATION_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    #[ignore = "requires dbus-run-session"]
    fn notify_round_trip_private_bus() {
        let _guard = NOTIFICATION_TEST_LOCK.lock().unwrap();
        let server = NotificationServer::new().expect("server");
        let conn = Connection::session().expect("client conn");
        // Call Notify via proxy
        let proxy = zbus::blocking::Proxy::new(
            &conn,
            NOTIFICATION_BUS_NAME,
            NOTIFICATION_PATH,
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
        let tracked = coord.state().tracked(&NotificationId::new("app", id));
        assert!(tracked.is_some());
        assert_eq!(
            tracked.unwrap().close_reason,
            Some(CloseReason::DismissedByServer)
        );
    }

    #[test]
    fn replacing_a_notification_resets_its_expiry_deadline() {
        let mut state = NotificationServerState::new();
        let id = NotificationId::new("app", 1);
        state.upsert(
            id.clone(),
            crate::domain::Notification::new(id.clone(), "App", "First", ""),
        );
        let first_version = state.tracked(&id).expect("tracked").version;
        let first_deadline = Instant::now() + Duration::from_secs(1);
        assert!(state.set_expiry(&id, first_deadline));
        assert_eq!(state.next_expiry(), Some(first_deadline));

        state.upsert(
            id.clone(),
            crate::domain::Notification::new(id.clone(), "App", "Second", ""),
        );
        let replaced = state.tracked(&id).expect("tracked");
        assert_ne!(replaced.version, first_version);
        assert_eq!(replaced.expiry, None);
        assert_eq!(state.next_expiry(), None);

        let second_deadline = Instant::now() + Duration::from_secs(2);
        assert!(state.set_expiry(&id, second_deadline));
        assert_eq!(state.next_expiry(), Some(second_deadline));
        assert!(state.expire_due(first_deadline).is_empty());
        assert_eq!(state.tracked(&id).expect("tracked").close_reason, None);

        let expired = state.expire_due(second_deadline);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].id, id);
        assert_eq!(
            expired[0].version,
            state.tracked(&id).expect("tracked").version
        );
        assert_eq!(
            state.tracked(&id).expect("tracked").close_reason,
            Some(CloseReason::Expired)
        );
    }

    #[test]
    #[ignore = "requires dbus-run-session"]
    fn private_bus_replacement_expiry_and_shutdown_release_the_name() {
        let _guard = NOTIFICATION_TEST_LOCK.lock().unwrap();
        let coordinator = Arc::new(Mutex::new(NotificationCoordinator::new()));
        let worker_coordinator = coordinator.clone();
        let (shutdown_tx, shutdown_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let server = NotificationServer::with_coordinator(worker_coordinator)
                .expect("create notification server");
            server.run_scheduler(shutdown_rx)
        });

        let client = Connection::session().expect("client connection");
        let bus = zbus::blocking::Proxy::new(
            &client,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .expect("bus proxy");
        let name_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let has_owner: bool = bus
                .call("NameHasOwner", &(NOTIFICATION_BUS_NAME,))
                .expect("check notification name");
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
        )
        .expect("notification proxy");
        let mut signals = proxy
            .receive_signal("NotificationClosed")
            .expect("subscribe to notification close signals");
        let (signal_tx, signal_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = (|| -> crate::Result<(u32, u32)> {
                let message = signals
                    .next()
                    .ok_or("notification close signal stream ended")?;
                Ok(message.body().deserialize::<(u32, u32)>()?)
            })();
            let _ = signal_tx.send(result);
        });

        let id: u32 = proxy
            .call(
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
            )
            .expect("notify");
        assert!(id > 0);
        std::thread::sleep(Duration::from_millis(50));
        let replacement_at = Instant::now();
        let replaced_id: u32 = proxy
            .call(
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
            )
            .expect("replace notification");
        assert_eq!(replaced_id, id);

        let (closed_id, reason) = signal_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("notification close signal")
            .expect("decode notification close signal");
        assert_eq!(closed_id, id);
        assert_eq!(reason, 1);
        assert!(
            replacement_at.elapsed() >= Duration::from_millis(400),
            "the replacement deadline did not replace the original deadline"
        );

        {
            let coord = coordinator.lock().unwrap();
            let tracked = coord
                .state()
                .tracked(&NotificationId::new("app", id))
                .expect("tracked notification");
            assert_eq!(tracked.close_reason, Some(CloseReason::Expired));
            assert_eq!(tracked.version, 2);
        }

        shutdown_tx.send(()).expect("request notification shutdown");
        handle
            .join()
            .expect("join notification worker")
            .expect("notification worker");
        let has_owner: bool = bus
            .call("NameHasOwner", &(NOTIFICATION_BUS_NAME,))
            .expect("check released notification name");
        assert!(!has_owner, "notification bus name was not released");
    }
}
