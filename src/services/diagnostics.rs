//! Runtime diagnostics data and bounded failure history.
//!
//! The diagnostics view reads confirmed shell state and service results. This
//! module contains no GPUI or socket code, so its report rules can be tested
//! without a compositor.

use std::collections::{BTreeMap, VecDeque};

use log::error;

use crate::Failure;
use crate::domain::Action;
use crate::services::bus_name::Claim;
use crate::services::state_sync::ConnectionStatus;

/// Maximum number of failed actions kept for the diagnostics view.
pub const MAX_RECENT_FAILURES: usize = 20;

/// Availability of one shell feature or service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Availability {
    /// The service is starting or has not produced a result yet.
    Pending,

    /// The service is available.
    Ready,

    /// The user disabled the feature.
    Disabled,

    /// The service works with a reduced capability or a failed transfer.
    Degraded,

    /// The service cannot run in the current environment.
    Unavailable,
}

impl Availability {
    /// Short label shown in the diagnostics view.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Ready => "Ready",
            Self::Disabled => "Disabled",
            Self::Degraded => "Degraded",
            Self::Unavailable => "Unavailable",
        }
    }
}

/// Runtime status shared by services that start on background threads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuntimeStatus {
    /// The service is starting.
    Pending,

    /// The service started and is usable.
    Ready,

    /// The service started, and waits for a bus name that another program
    /// owns. It becomes usable when that program exits.
    Waiting,

    /// The service could not start.
    Unavailable(Failure),
}

impl From<Claim> for RuntimeStatus {
    fn from(claim: Claim) -> Self {
        match claim {
            Claim::Owned => Self::Ready,
            Claim::Waiting => Self::Waiting,
        }
    }
}

/// A background worker the shell starts as it opens.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Worker {
    Backlight,
    Battery,
    Clipboard,
    Launcher,
    Media,
    Network,
    Notifications,
    Sensors,
    Tray,
    Volume,
}

impl Worker {
    /// The worker's name in log lines and in Diagnostics reasons.
    fn name(self) -> &'static str {
        match self {
            Self::Backlight => "backlight worker",
            Self::Battery => "battery worker",
            Self::Clipboard => "clipboard worker",
            Self::Launcher => "launcher worker",
            Self::Media => "media worker",
            Self::Network => "network watcher",
            Self::Notifications => "notification server thread",
            Self::Sensors => "sensors thread",
            Self::Tray => "tray worker",
            Self::Volume => "volume worker",
        }
    }

    /// Log that the worker failed to start, and return the reason Diagnostics
    /// shows for its feature.
    pub fn start_failure(self, error: &crate::Error) -> Failure {
        let name = self.name();
        error!("failed to start the {name}: {error}");
        crate::Error::custom(format!("The {name} could not start: {error}")).into()
    }
}

/// One confirmed compositor output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputReport {
    pub name: String,
    pub focused: bool,
    pub carries_bar: bool,
    pub logical_width: Option<u32>,

    /// The output belongs to an older or incomplete compositor session.
    pub stale: bool,
}

/// One feature row in the diagnostics view.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeatureReport {
    pub name: String,
    pub availability: Availability,
    pub detail: String,
}

impl FeatureReport {
    pub fn new(
        name: impl Into<String>,
        availability: Availability,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            availability,
            detail: detail.into(),
        }
    }

    /// The Notifications row, with how many notifications the server tracks
    /// and how many of them are unread.
    pub fn from_notification_status(status: &RuntimeStatus, tracked: usize, unread: u32) -> Self {
        let (availability, detail) = match status {
            RuntimeStatus::Pending => (
                Availability::Pending,
                format!("Starting; {tracked} tracked, {unread} unread"),
            ),
            RuntimeStatus::Ready => (
                Availability::Ready,
                format!("{tracked} tracked, {unread} unread"),
            ),
            RuntimeStatus::Waiting => (
                Availability::Pending,
                "Another program shows notifications; waiting for it to exit".to_owned(),
            ),
            RuntimeStatus::Unavailable(reason) => (Availability::Unavailable, reason.to_string()),
        };
        Self::new("Notifications", availability, detail)
    }

    /// The System tray row, with how many items the bar shows.
    pub fn from_tray_status(status: &RuntimeStatus, visible: usize) -> Self {
        let (availability, detail) = match status {
            RuntimeStatus::Pending => (
                Availability::Pending,
                "Registering the StatusNotifierWatcher".to_owned(),
            ),
            RuntimeStatus::Ready => (Availability::Ready, format!("{visible} visible items")),
            RuntimeStatus::Waiting => (
                Availability::Pending,
                "Another program hosts the tray; waiting for it to exit".to_owned(),
            ),
            RuntimeStatus::Unavailable(reason) => (Availability::Unavailable, reason.to_string()),
        };
        Self::new("System tray", availability, detail)
    }
}

/// One failed user action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailureReport {
    pub action: String,
    pub message: Failure,
}

/// Bounded history of failed actions, and the workers that failed to start.
///
/// New entries are kept at the front. Repeating the same action and message
/// does not fill the history with duplicate polling failures.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FailureHistory {
    entries: VecDeque<FailureReport>,

    /// Why each worker that failed to start did not start. Nothing starts such
    /// a worker again, so an entry stays for as long as the shell runs.
    start_failures: BTreeMap<Worker, Failure>,
}

impl FailureHistory {
    /// Record a failed action.
    pub fn record(&mut self, action: impl Into<String>, message: impl Into<Failure>) {
        let action = action.into();
        let message = message.into();
        if self
            .entries
            .front()
            .is_some_and(|entry| entry.action == action && entry.message == message)
        {
            return;
        }
        self.entries.push_front(FailureReport { action, message });
        while self.entries.len() > MAX_RECENT_FAILURES {
            self.entries.pop_back();
        }
    }

    /// Failed actions, newest first.
    pub fn entries(&self) -> impl Iterator<Item = &FailureReport> {
        self.entries.iter()
    }

    /// Keep a worker that started, or record why it did not.
    ///
    /// Every startup arm passes its spawn result through here, so a failed
    /// start is logged and its feature shows as Unavailable in Diagnostics.
    pub fn record_start<T>(&mut self, worker: Worker, started: crate::Result<T>) -> Option<T> {
        started
            .inspect_err(|error| self.record_start_failure(worker, error))
            .ok()
    }

    /// Record that `worker` failed to start, and log it.
    pub fn record_start_failure(&mut self, worker: Worker, error: &crate::Error) {
        self.start_failures
            .insert(worker, worker.start_failure(error));
    }

    /// Why `worker` did not start, when its start failed.
    pub fn start_failure(&self, worker: Worker) -> Option<&Failure> {
        self.start_failures.get(&worker)
    }
}

/// The compositor connection row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectionReport {
    pub availability: Availability,
    pub detail: String,
}

impl ConnectionReport {
    pub fn from_status(status: &ConnectionStatus) -> Self {
        match status {
            ConnectionStatus::Connecting => Self {
                availability: Availability::Pending,
                detail: "Waiting for a confirmed compositor snapshot".to_owned(),
            },
            ConnectionStatus::Connected => Self {
                availability: Availability::Ready,
                detail: "Snapshot and event stream are live".to_owned(),
            },
            ConnectionStatus::Unavailable {
                reason,
                retrying: true,
            } => Self {
                availability: Availability::Degraded,
                detail: format!("{reason}; retrying"),
            },
            ConnectionStatus::Unavailable {
                reason,
                retrying: false,
            } => Self {
                availability: Availability::Unavailable,
                detail: reason.to_string(),
            },
        }
    }
}

/// The complete diagnostics report shown by the shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiagnosticsReport {
    pub connection: ConnectionReport,
    pub outputs: Vec<OutputReport>,
    pub features: Vec<FeatureReport>,
    pub failures: Vec<FailureReport>,
}

/// A short label for a typed compositor action.
pub fn action_label(action: &Action) -> String {
    match action {
        Action::FocusWorkspace(id) => format!("Focus workspace {id}"),
        Action::ActivateWindow(id) => format!("Activate window {}", id.as_str()),
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::Error;
    use crate::domain::WorkspaceId;

    #[test]
    fn test_services_diagnostics_record_keeps_newest_entries_first() -> Result<()> {
        // -- Setup & Fixtures
        let mut history = FailureHistory::default();

        // -- Exec
        history.record("First", Error::custom("one"));
        history.record("Second", Error::custom("two"));

        // -- Check
        let entries: Vec<_> = history.entries().collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].action, "Second");
        assert_eq!(entries[1].action, "First");

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_record_is_bounded() -> Result<()> {
        // -- Setup & Fixtures
        let mut history = FailureHistory::default();

        // -- Exec
        for index in 0..(MAX_RECENT_FAILURES + 5) {
            history.record(format!("Action {index}"), Error::custom("failed"));
        }

        // -- Check
        let entries: Vec<_> = history.entries().collect();
        assert_eq!(entries.len(), MAX_RECENT_FAILURES);
        assert_eq!(entries[0].action, "Action 24");
        assert_eq!(entries[MAX_RECENT_FAILURES - 1].action, "Action 5");

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_record_repeated_failures_do_not_fill_history() -> Result<()> {
        // -- Setup & Fixtures
        let mut history = FailureHistory::default();

        // -- Exec
        history.record("Read volume", Error::custom("no sink"));
        history.record("Read volume", Error::custom("no sink"));
        history.record("Read volume", Error::custom("no sink"));

        // -- Check
        assert_eq!(history.entries().count(), 1);

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_record_start_keeps_started_worker() -> Result<()> {
        // -- Setup & Fixtures
        let mut history = FailureHistory::default();

        // -- Exec
        let started = history.record_start(Worker::Media, Ok("worker"));

        // -- Check
        assert_eq!(started, Some("worker"));
        assert_eq!(history.start_failure(Worker::Media), None);

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_record_start_failed_start_names_worker_and_cause() -> Result<()> {
        // -- Setup & Fixtures
        let mut history = FailureHistory::default();
        let refused = std::io::Error::other("the OS refused a thread");

        // -- Exec
        let started = history.record_start::<()>(Worker::Media, Err(refused.into()));

        // -- Check
        assert_eq!(started, None);
        let reason = history
            .start_failure(Worker::Media)
            .ok_or("Should record why the media worker did not start")?;
        assert_eq!(
            reason.to_string(),
            "The media worker could not start: the OS refused a thread"
        );
        assert_eq!(history.start_failure(Worker::Battery), None);
        assert_eq!(history.entries().count(), 0);

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_runtime_status_from_claim_waiting_is_not_a_failure() -> Result<()>
    {
        // -- Exec & Check
        assert_eq!(RuntimeStatus::from(Claim::Owned), RuntimeStatus::Ready);
        assert_eq!(RuntimeStatus::from(Claim::Waiting), RuntimeStatus::Waiting);

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_from_notification_status_waiting_names_the_other_program()
    -> Result<()> {
        // -- Exec
        let waiting = FeatureReport::from_notification_status(&RuntimeStatus::Waiting, 0, 0);
        let ready = FeatureReport::from_notification_status(&RuntimeStatus::Ready, 3, 1);
        let starting = FeatureReport::from_notification_status(&RuntimeStatus::Pending, 0, 0);
        let failed = FeatureReport::from_notification_status(
            &RuntimeStatus::Unavailable(Error::custom("no session bus").into()),
            0,
            0,
        );

        // -- Check
        assert_eq!(
            waiting,
            FeatureReport::new(
                "Notifications",
                Availability::Pending,
                "Another program shows notifications; waiting for it to exit",
            )
        );
        assert_eq!(
            ready,
            FeatureReport::new("Notifications", Availability::Ready, "3 tracked, 1 unread")
        );
        assert_eq!(
            starting,
            FeatureReport::new(
                "Notifications",
                Availability::Pending,
                "Starting; 0 tracked, 0 unread",
            )
        );
        assert_eq!(
            failed,
            FeatureReport::new("Notifications", Availability::Unavailable, "no session bus")
        );

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_from_tray_status_waiting_names_the_other_program() -> Result<()> {
        // -- Exec
        let waiting = FeatureReport::from_tray_status(&RuntimeStatus::Waiting, 2);
        let ready = FeatureReport::from_tray_status(&RuntimeStatus::Ready, 2);
        let starting = FeatureReport::from_tray_status(&RuntimeStatus::Pending, 0);
        let failed = FeatureReport::from_tray_status(
            &RuntimeStatus::Unavailable(Error::custom("no session bus").into()),
            0,
        );

        // -- Check
        assert_eq!(
            waiting,
            FeatureReport::new(
                "System tray",
                Availability::Pending,
                "Another program hosts the tray; waiting for it to exit",
            )
        );
        assert_eq!(
            ready,
            FeatureReport::new("System tray", Availability::Ready, "2 visible items")
        );
        assert_eq!(
            starting,
            FeatureReport::new(
                "System tray",
                Availability::Pending,
                "Registering the StatusNotifierWatcher",
            )
        );
        assert_eq!(
            failed,
            FeatureReport::new("System tray", Availability::Unavailable, "no session bus")
        );

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_connection_report_from_status_keeps_reason() -> Result<()> {
        // -- Exec
        let report = ConnectionReport::from_status(&ConnectionStatus::Unavailable {
            reason: Error::custom("socket closed").into(),
            retrying: true,
        });

        // -- Check
        assert_eq!(report.availability, Availability::Degraded);
        assert!(report.detail.contains("socket closed"));
        assert!(report.detail.contains("retrying"));

        Ok(())
    }

    #[test]
    fn test_services_diagnostics_action_label_includes_action_identity() -> Result<()> {
        // -- Setup & Fixtures
        let workspace = WorkspaceId::new(3);

        // -- Exec & Check
        assert_eq!(
            action_label(&Action::FocusWorkspace(workspace)),
            "Focus workspace 3"
        );

        Ok(())
    }
}

// endregion: --- Tests
