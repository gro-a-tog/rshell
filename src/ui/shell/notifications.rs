//! The count of unread notifications.

use std::sync::PoisonError;

use crate::ui::shell::ShellApp;

impl ShellApp {
    /// Get the notification unread count.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    pub fn notification_unread_count(&self) -> u32 {
        self.notification_coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .state()
            .unread_count()
    }
}
