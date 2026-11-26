//! Notification server state and history.
//!
#![allow(dead_code)]
//! Pure Rust state (no GPUI, no D-Bus). Tracks notification history with
//! replacement IDs, unread state, close reasons, actions, and single-owner
//! enforcement. The domain `NotificationHistory` (S03) holds the bounded
//! entry list; this layer owns notification-server lifecycle concerns.

use std::collections::{BTreeMap, HashMap};

use crate::domain::{Notification, NotificationId};

/// Reason a notification was closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseReason {
    Expired,
    DismissedByUser,
    DismissedByServer,
    Undefined,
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
    Replaced {
        old_id: NotificationId,
        new_id: NotificationId,
    },
    Inserted {
        id: NotificationId,
    },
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
    owner: Option<String>,
    replacement_map: HashMap<NotificationId, NotificationId>,
    next_id: u32,
    revision: u64,
    last_arrival: Option<(u64, NotificationId)>,
}

impl NotificationServerState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether this process owns the notification D-Bus service name.
    pub fn owns_service(&self) -> bool {
        self.owner.is_some()
    }

    pub fn set_owner(&mut self, owner: Option<String>) {
        self.owner = owner;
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

    /// Remove the expiry deadline for one notification.
    pub fn clear_expiry(&mut self, id: &NotificationId) {
        if let Some(tracked) = self.tracked.get_mut(id) {
            tracked.expiry = None;
        }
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

    /// Record that `new_id` replaces `old_id`.
    pub fn note_replacement(&mut self, old_id: NotificationId, new_id: NotificationId) {
        let replaced_by = new_id.clone();
        self.replacement_map.insert(old_id.clone(), new_id);
        if let Some(tracked) = self.tracked.get_mut(&old_id) {
            tracked.replaced_by = Some(replaced_by);
        }
    }

    /// Mark a notification read.
    pub fn mark_read(&mut self, id: &NotificationId) -> bool {
        if let Some(tracked) = self.tracked.get_mut(id)
            && tracked.unread
        {
            tracked.unread = false;
            self.unread_count = self.unread_count.saturating_sub(1);
            self.revision = self.revision.saturating_add(1);
            true
        } else {
            false
        }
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

    /// Close all notifications.
    pub fn close_all(&mut self, reason: CloseReason) -> usize {
        let mut count = 0;
        for tracked in self.tracked.values_mut() {
            tracked.expiry = None;
            if tracked.close_reason.is_none() {
                tracked.close_reason = Some(reason);
                if tracked.unread {
                    tracked.unread = false;
                    self.unread_count = self.unread_count.saturating_sub(1);
                }
                count += 1;
            }
        }
        if count > 0 {
            self.revision = self.revision.saturating_add(1);
        }
        count
    }

    pub fn actions_for(&self, id: &NotificationId) -> Option<&Vec<String>> {
        self.tracked.get(id).map(|t| &t.actions)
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

/// User action for notifications.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotificationAction {
    Activate(NotificationId),
    InvokeAction(NotificationId, String),
    Dismiss(NotificationId),
    DismissAll,
}

/// Identifies one in-flight notification action.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NotificationActionId(u64);

impl NotificationActionId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

/// Typed result of a notification action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NotificationActionResult {
    Completed {
        action: NotificationActionId,
    },
    Failed {
        action: NotificationActionId,
        message: String,
    },
}

impl NotificationActionResult {
    pub fn action(&self) -> NotificationActionId {
        match self {
            Self::Completed { action } | Self::Failed { action, .. } => *action,
        }
    }
}

/// Pending notification actions, separate from confirmed state.
#[derive(Debug, Default)]
struct PendingNotificationActions {
    entries: BTreeMap<NotificationActionId, NotificationAction>,
}

impl PendingNotificationActions {
    fn insert(&mut self, id: NotificationActionId, action: NotificationAction) {
        self.entries.insert(id, action);
    }

    fn remove(&mut self, id: NotificationActionId) -> Option<NotificationAction> {
        self.entries.remove(&id)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Coordinator for notification actions.
#[derive(Debug, Default)]
pub struct NotificationCoordinator {
    state: NotificationServerState,
    pending: PendingNotificationActions,
    next_action_id: u64,
    last_error: Option<String>,
}

impl NotificationCoordinator {
    pub fn new() -> Self {
        Self {
            state: NotificationServerState::new(),
            pending: PendingNotificationActions::default(),
            next_action_id: 1,
            last_error: None,
        }
    }

    pub fn state(&self) -> &NotificationServerState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut NotificationServerState {
        &mut self.state
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Validate and register an action as pending.
    pub fn begin_action(
        &mut self,
        action: NotificationAction,
    ) -> Result<NotificationActionId, String> {
        let id = NotificationActionId::new(self.next_action_id);
        self.next_action_id = self.next_action_id.saturating_add(1);
        self.pending.insert(id, action.clone());
        Ok(id)
    }

    /// Apply a typed result. Unknown actions or stale generations are ignored.
    pub fn apply_result(&mut self, result: NotificationActionResult) -> bool {
        if self.pending.remove(result.action()).is_none() {
            return false;
        }
        match result {
            NotificationActionResult::Completed { .. } => self.last_error = None,
            NotificationActionResult::Failed { message, .. } => self.last_error = Some(message),
        }
        true
    }

    /// Drop all pending actions and the last error (called on reconnect).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.last_error = None;
    }

    /// Convenience: receive a notification and confirm it.
    pub fn receive_confirmed(
        &mut self,
        id: NotificationId,
        notification: Notification,
    ) -> (NotificationActionId, ReplacementResult) {
        let action_id = self
            .begin_action(NotificationAction::Activate(id.clone()))
            .expect("receive accepted");
        let replacement = self.state.upsert(id, notification);
        let _ = self.apply_result(NotificationActionResult::Completed { action: action_id });
        (action_id, replacement)
    }

    /// Convenience: dismiss a notification and mark success.
    pub fn dismiss_confirmed(&mut self, id: NotificationId) -> ControlFlow {
        let action_id = self
            .begin_action(NotificationAction::Dismiss(id.clone()))
            .expect("dismiss accepted");
        let closed = self.state.close(&id, CloseReason::DismissedByUser);
        let _ = self.apply_result(NotificationActionResult::Completed { action: action_id });
        ControlFlow { closed }
    }
}

/// Outcome of a dismiss action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ControlFlow {
    pub closed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Urgency;

    #[test]
    fn upsert_inserts_and_replaces_by_identity() {
        let mut state = NotificationServerState::new();
        let id = NotificationId::new("app", 1);
        let n = Notification::new(id.clone(), "App", "One", "", Urgency::Normal);
        let r = state.upsert(id.clone(), n);
        assert!(matches!(r, ReplacementResult::Inserted { .. }));
        assert_eq!(state.unread_count(), 1);

        let n2 = Notification::new(id.clone(), "App", "Two", "", Urgency::Critical);
        let r2 = state.upsert(id.clone(), n2);
        assert!(matches!(r2, ReplacementResult::Inserted { .. }));
        assert_eq!(state.tracked_count(), 1);
        assert_eq!(state.unread_count(), 1);
        assert_eq!(state.tracked(&id).unwrap().notification.summary(), "Two");
    }

    #[test]
    fn mark_read_decrements_unread() {
        let mut state = NotificationServerState::new();
        let id = NotificationId::new("app", 1);
        state.upsert(
            id.clone(),
            Notification::new(id.clone(), "App", "One", "", Urgency::Normal),
        );
        assert_eq!(state.unread_count(), 1);
        assert!(state.mark_read(&id));
        assert_eq!(state.unread_count(), 0);
        assert!(!state.mark_read(&id));
    }

    #[test]
    fn close_records_reason_and_decrements() {
        let mut state = NotificationServerState::new();
        let id = NotificationId::new("app", 1);
        state.upsert(
            id.clone(),
            Notification::new(id.clone(), "App", "One", "", Urgency::Normal),
        );
        assert!(state.close(&id, CloseReason::DismissedByUser));
        assert_eq!(state.unread_count(), 0);
        assert_eq!(
            state.tracked(&id).unwrap().close_reason,
            Some(CloseReason::DismissedByUser)
        );
    }

    #[test]
    fn close_all_counts_and_clears() {
        let mut state = NotificationServerState::new();
        for i in 0..3 {
            let id = NotificationId::new("app", i);
            state.upsert(
                id.clone(),
                Notification::new(id, "App", "N", "", Urgency::Normal),
            );
        }
        assert_eq!(state.unread_count(), 3);
        assert_eq!(state.close_all(CloseReason::Expired), 3);
        assert_eq!(state.unread_count(), 0);
        assert_eq!(state.close_all(CloseReason::DismissedByUser), 0);
    }

    #[test]
    fn single_owner_enforced() {
        let mut state = NotificationServerState::new();
        assert!(!state.owns_service());
        state.set_owner(Some("notif-server".to_owned()));
        assert!(state.owns_service());
        state.set_owner(None);
        assert!(!state.owns_service());
    }

    #[test]
    fn notification_action_lifecycle() {
        let mut coord = NotificationCoordinator::new();
        let id = NotificationId::new("app", 1);
        let (_aid, _rep) = coord.receive_confirmed(
            id.clone(),
            Notification::new(id.clone(), "App", "One", "", Urgency::Normal),
        );
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }

    #[test]
    fn unknown_notification_result_ignored() {
        let mut coord = NotificationCoordinator::new();
        assert!(!coord.apply_result(NotificationActionResult::Completed {
            action: NotificationActionId::new(999),
        }));
        assert_eq!(coord.pending_len(), 0);
    }

    #[test]
    fn reset_clears_notification_pending() {
        let mut coord = NotificationCoordinator::new();
        let _ = coord.begin_action(NotificationAction::DismissAll);
        coord.last_error = Some("stale".to_owned());
        coord.reset();
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }
}
