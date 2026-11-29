//! Notification server state and history.
//!
//! Pure Rust state (no GPUI, no D-Bus). Tracks notification history with
//! replacement IDs, unread state, close reasons, and actions.

use std::collections::BTreeMap;

use crate::domain::{Notification, NotificationId};

/// Reason a notification was closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseReason {
    Expired,
    DismissedByUser,
    DismissedByServer,
}

/// Deadline for one notification version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotificationExpiry {
    pub deadline: std::time::Instant,
    pub version: u64,
}

/// One tracked notification with server-side metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackedNotification {
    pub notification: Notification,
    pub unread: bool,
    pub actions: Vec<String>,
    pub close_reason: Option<CloseReason>,
    pub replaced_by: Option<NotificationId>,
    /// Version changes whenever the notification is replaced.
    pub version: u64,
    /// Optional expiry deadline for this version.
    pub expiry: Option<NotificationExpiry>,
}

/// Result of replacing a notification by ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReplacementResult {
    Inserted { id: NotificationId },
}

/// One notification version closed by the expiry scheduler.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExpiredNotification {
    pub id: NotificationId,
    pub serial: u32,
    pub version: u64,
}

const MAX_HISTORY: usize = 256;

/// Confirmed notification server state.
#[derive(Clone, Debug, Default)]
pub struct NotificationServerState {
    tracked: BTreeMap<NotificationId, TrackedNotification>,
    order: std::collections::VecDeque<NotificationId>,
    unread_count: u32,
    next_id: u32,
    revision: u64,
    last_arrival: Option<(u64, NotificationId)>,
}

impl NotificationServerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tracked_count(&self) -> usize {
        self.tracked.len()
    }

    pub fn unread_count(&self) -> u32 {
        self.unread_count
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn latest_arrival(&self) -> Option<(u64, &TrackedNotification)> {
        let (revision, id) = self.last_arrival.as_ref()?;
        Some((*revision, self.tracked.get(id)?))
    }

    fn record_arrival(&mut self, id: &NotificationId) {
        self.revision = self.revision.saturating_add(1);
        self.last_arrival = Some((self.revision, id.clone()));
    }

    pub fn tracked(&self, id: &NotificationId) -> Option<&TrackedNotification> {
        self.tracked.get(id)
    }

    pub fn tracked_notifications(&self) -> impl Iterator<Item = &TrackedNotification> {
        self.tracked.values()
    }

    /// Allocate a unique nonzero server ID independent of history length.
    pub fn allocate_serial(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        self.next_id
    }

    /// Register or replace a notification by identity.
    pub fn upsert(&mut self, id: NotificationId, notification: Notification) -> ReplacementResult {
        if self.tracked.contains_key(&id) {
            if let Some(tracked) = self.tracked.get_mut(&id) {
                let was_unread = tracked.unread;
                tracked.notification = notification;
                tracked.unread = true;
                tracked.close_reason = None;
                tracked.replaced_by = None;
                tracked.version = tracked.version.wrapping_add(1);
                tracked.expiry = None;
                if !was_unread {
                    self.unread_count = self.unread_count.saturating_add(1);
                }
                self.record_arrival(&id);
            }
            return ReplacementResult::Inserted { id };
        }
        let tracked = TrackedNotification {
            notification,
            unread: true,
            actions: Vec::new(),
            close_reason: None,
            replaced_by: None,
            version: 1,
            expiry: None,
        };
        self.tracked.insert(id.clone(), tracked);
        self.order.push_back(id.clone());
        self.unread_count = self.unread_count.saturating_add(1);
        self.record_arrival(&id);
        self.prune_history();
        ReplacementResult::Inserted { id }
    }

    fn prune_history(&mut self) {
        while self.tracked.len() > MAX_HISTORY {
            if let Some(old) = self.order.pop_front() {
                if let Some(t) = self.tracked.get(&old)
                    && t.unread
                {
                    self.unread_count = self.unread_count.saturating_sub(1);
                }
                self.tracked.remove(&old);
            } else {
                break;
            }
        }
    }

    /// Attach an expiry deadline to the current notification version.
    pub fn set_expiry(&mut self, id: &NotificationId, deadline: std::time::Instant) -> bool {
        let Some(tracked) = self.tracked.get_mut(id) else {
            return false;
        };
        tracked.expiry = Some(NotificationExpiry {
            deadline,
            version: tracked.version,
        });
        true
    }

    /// The earliest active expiry deadline.
    pub fn next_expiry(&self) -> Option<std::time::Instant> {
        self.tracked
            .values()
            .filter_map(|tracked| tracked.expiry.map(|expiry| expiry.deadline))
            .min()
    }

    /// Close notifications whose current version deadline has passed.
    pub fn expire_due(&mut self, now: std::time::Instant) -> Vec<ExpiredNotification> {
        let due: Vec<(NotificationId, u64)> = self
            .tracked
            .iter()
            .filter_map(|(id, tracked)| {
                tracked
                    .expiry
                    .filter(|expiry| expiry.deadline <= now)
                    .map(|expiry| (id.clone(), expiry.version))
            })
            .collect();
        let mut expired = Vec::new();
        for (id, version) in due {
            let Some(tracked) = self.tracked.get_mut(&id) else {
                continue;
            };
            if tracked.version != version
                || tracked.close_reason.is_some()
                || tracked
                    .expiry
                    .is_none_or(|expiry| expiry.version != version || expiry.deadline > now)
            {
                continue;
            }
            tracked.expiry = None;
            tracked.close_reason = Some(CloseReason::Expired);
            if tracked.unread {
                tracked.unread = false;
                self.unread_count = self.unread_count.saturating_sub(1);
            }
            self.revision = self.revision.saturating_add(1);
            let serial = id.serial();
            expired.push(ExpiredNotification {
                id,
                serial,
                version,
            });
        }
        expired
    }

    /// Find an outstanding notification id by serial.
    pub fn find_by_serial(&self, serial: u32) -> Option<NotificationId> {
        self.tracked
            .keys()
            .find(|k| {
                k.serial() == serial
                    && self
                        .tracked
                        .get(k)
                        .map(|t| t.close_reason.is_none())
                        .unwrap_or(false)
            })
            .cloned()
    }

    /// Mark all notifications read.
    pub fn mark_all_read(&mut self) {
        let mut changed = false;
        for tracked in self.tracked.values_mut() {
            if tracked.unread {
                tracked.unread = false;
                changed = true;
            }
        }
        self.unread_count = 0;
        if changed {
            self.revision = self.revision.saturating_add(1);
        }
    }

    /// Close a notification with a reason.
    pub fn close(&mut self, id: &NotificationId, reason: CloseReason) -> bool {
        if let Some(tracked) = self.tracked.get_mut(id) {
            tracked.expiry = None;
            tracked.close_reason = Some(reason);
            if tracked.unread {
                tracked.unread = false;
                self.unread_count = self.unread_count.saturating_sub(1);
            }
            self.revision = self.revision.saturating_add(1);
            true
        } else {
            false
        }
    }

    pub fn set_actions(&mut self, id: &NotificationId, actions: Vec<String>) -> bool {
        if let Some(tracked) = self.tracked.get_mut(id) {
            tracked.actions = actions;
            true
        } else {
            false
        }
    }
}

/// Coordinator for notification actions.
#[derive(Debug, Default)]
pub struct NotificationCoordinator {
    state: NotificationServerState,
}

impl NotificationCoordinator {
    pub fn new() -> Self {
        Self {
            state: NotificationServerState::new(),
        }
    }

    pub fn state(&self) -> &NotificationServerState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut NotificationServerState {
        &mut self.state
    }

    /// Convenience: receive a notification and confirm it.
    #[cfg(test)]
    pub fn receive_confirmed(
        &mut self,
        id: NotificationId,
        notification: Notification,
    ) -> ReplacementResult {
        self.state.upsert(id, notification)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_inserts_and_replaces_by_identity() {
        let mut state = NotificationServerState::new();
        let id = NotificationId::new("app", 1);
        let n = Notification::new(id.clone(), "App", "One", "");
        let r = state.upsert(id.clone(), n);
        assert!(matches!(r, ReplacementResult::Inserted { .. }));
        assert_eq!(state.unread_count(), 1);

        let n2 = Notification::new(id.clone(), "App", "Two", "");
        let r2 = state.upsert(id.clone(), n2);
        assert!(matches!(r2, ReplacementResult::Inserted { .. }));
        assert_eq!(state.tracked_count(), 1);
        assert_eq!(state.unread_count(), 1);
        assert_eq!(state.tracked(&id).unwrap().notification.summary(), "Two");
    }

    #[test]
    fn close_records_reason_and_decrements() {
        let mut state = NotificationServerState::new();
        let id = NotificationId::new("app", 1);
        state.upsert(id.clone(), Notification::new(id.clone(), "App", "One", ""));
        assert!(state.close(&id, CloseReason::DismissedByUser));
        assert_eq!(state.unread_count(), 0);
        assert_eq!(
            state.tracked(&id).unwrap().close_reason,
            Some(CloseReason::DismissedByUser)
        );
    }
}
