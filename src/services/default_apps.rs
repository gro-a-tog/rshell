//! The user's default applications, read and changed through GIO.
//!
//! `gio mime` reads and writes the per-user associations in `mimeapps.list`.
//! Every call runs on the `rshell-default-apps` worker thread, which takes one
//! [`Command`] at a time and answers each with one [`Update`].

use std::{
    sync::mpsc::{self, SyncSender},
    time::Duration,
};

use log::warn;

use crate::{Error, Failure};

/// Longest one `gio mime` call may run.
const GIO_TIMEOUT: Duration = Duration::from_secs(3);

const GIO_MISSING: &str = "The gio tool from GLib is not installed";
const READ_FAILED: &str = "GIO could not read the default application";
const CHANGE_FAILED: &str = "GIO could not change the default application";
const UNCONFIRMED: &str = "The desktop still reports a different default";

/// A kind of file or link that opens in a default application.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    Pdf,
    Web,
    Email,
    Folders,
    Text,
}

impl Category {
    /// Every category, in the order Settings lists them.
    pub const ALL: [Self; 5] = [Self::Pdf, Self::Web, Self::Email, Self::Folders, Self::Text];

    /// The name Settings shows for the category.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF viewer",
            Self::Web => "Web browser",
            Self::Email => "Email links",
            Self::Folders => "File manager",
            Self::Text => "Plain text editor",
        }
    }

    /// The content type whose default is the category's default.
    fn content_type(self) -> &'static str {
        match self {
            Self::Pdf => "application/pdf",
            Self::Web => "x-scheme-handler/https",
            Self::Email => "x-scheme-handler/mailto",
            Self::Folders => "inode/directory",
            Self::Text => "text/plain",
        }
    }

    /// Every content type a change sets, so that both web schemes open in
    /// the same browser.
    fn content_types(self) -> impl Iterator<Item = &'static str> {
        let also: &[&str] = match self {
            Self::Web => &["x-scheme-handler/http"],
            Self::Pdf | Self::Email | Self::Folders | Self::Text => &[],
        };
        std::iter::once(self.content_type()).chain(also.iter().copied())
    }
}

/// The applications that can open a category, and the one that does.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Association {
    /// Desktop file id of the default application.
    pub default: Option<String>,

    /// Desktop file ids of the registered applications.
    pub applications: Vec<String>,
}

pub type Reading = Result<Association, Failure>;

/// A request to the worker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    /// Read every category.
    Read,

    /// Make `application` the default for `category`.
    SetDefault {
        category: Category,
        application: String,
    },
}

/// The worker's answer to one [`Command`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Update {
    /// Every category's reading, in [`Category::ALL`] order.
    Read(Vec<(Category, Reading)>),

    /// The reading after a change, and why the change did not take effect.
    Changed {
        category: Category,
        reading: Reading,
        error: Option<Failure>,
    },
}

/// Where the associations are kept. Tests use a fake backend.
pub trait Backend: Send + 'static {
    fn read(&self, content_type: &str) -> crate::Result<Association>;

    fn set_default(&self, content_type: &str, application: &str) -> crate::Result<()>;
}

/// The real backend: `gio mime` from GLib.
struct Gio;

impl Backend for Gio {
    fn read(&self, content_type: &str) -> crate::Result<Association> {
        Ok(parse_association(&gio(content_type, None)?))
    }

    fn set_default(&self, content_type: &str, application: &str) -> crate::Result<()> {
        gio(content_type, Some(application)).map(|_| ())
    }
}

/// Run `gio mime` in the C locale, which `parse_association` reads.
fn gio(content_type: &str, application: Option<&str>) -> crate::Result<String> {
    // `env` reports a missing gio only as text on its stderr.
    if !on_path("gio") {
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into());
    }
    let args = ["LC_ALL=C", "gio", "mime", content_type]
        .into_iter()
        .chain(application)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    super::volume::run_bounded("env", &args, GIO_TIMEOUT)
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// Parse what `gio mime <content type>` prints in the C locale.
fn parse_association(output: &str) -> Association {
    let mut result = Association::default();
    let mut registered = false;
    for line in output.lines() {
        if line.starts_with("Default application for ") {
            result.default = line.rsplit_once(": ").map(|(_, id)| id.to_owned());
        } else if line == "Registered applications:" {
            registered = true;
        } else if registered {
            if let Some(id) = line.strip_prefix('\t') {
                result.applications.push(id.to_owned());
            } else {
                break;
            }
        }
    }
    result
}

/// Log a backend error and return the failure Settings shows in its place.
///
/// A backend error can hold raw `gio` output, which belongs in the log.
fn failure(shown: &'static str, content_type: &str, error: &Error) -> Failure {
    warn!("{shown} for {content_type}: {}", error.to_string().trim());
    let missing = matches!(error, Error::Io(error) if error.kind() == std::io::ErrorKind::NotFound);
    Error::custom(if missing { GIO_MISSING } else { shown }).into()
}

fn read(backend: &impl Backend, category: Category) -> Reading {
    let content_type = category.content_type();
    backend
        .read(content_type)
        .map_err(|error| failure(READ_FAILED, content_type, &error))
}

/// Set the default for every content type of `category`, then read it back.
///
/// The reading is what the desktop reports afterwards, so a failed change
/// still shows the default that is in effect.
fn set_default(
    backend: &impl Backend,
    category: Category,
    application: &str,
) -> (Reading, Option<Failure>) {
    let action = category.content_types().try_for_each(|content_type| {
        backend
            .set_default(content_type, application)
            .map_err(|error| failure(CHANGE_FAILED, content_type, &error))
    });
    let reading = read(backend, category);
    let confirmed = reading
        .as_ref()
        .is_ok_and(|association| association.default.as_deref() == Some(application));
    let error = match action {
        Err(error) => Some(error),
        Ok(()) if confirmed => None,
        Ok(()) => Some(Error::custom(UNCONFIRMED).into()),
    };
    (reading, error)
}

fn answer(backend: &impl Backend, command: Command) -> Update {
    match command {
        Command::Read => Update::Read(
            Category::ALL
                .into_iter()
                .map(|category| (category, read(backend, category)))
                .collect(),
        ),
        Command::SetDefault {
            category,
            application,
        } => {
            let (reading, error) = set_default(backend, category, &application);
            Update::Changed {
                category,
                reading,
                error,
            }
        }
    }
}

/// Start the worker on GIO.
pub fn watch() -> crate::Result<(SyncSender<Command>, async_channel::Receiver<Update>)> {
    watch_with(Gio)
}

/// Start the worker on `backend`. It stops when either channel end is dropped.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub fn watch_with(
    backend: impl Backend,
) -> crate::Result<(SyncSender<Command>, async_channel::Receiver<Update>)> {
    let (commands, requests) = mpsc::sync_channel(1);
    let (updates, receiver) = async_channel::unbounded();
    std::thread::Builder::new()
        .name(crate::services::thread_name::DEFAULT_APPS.into())
        .spawn(move || {
            while let Ok(command) = requests.recv() {
                if updates.send_blocking(answer(&backend, command)).is_err() {
                    break;
                }
            }
        })?;
    Ok((commands, receiver))
}

// region:    --- Test Support

/// Test doubles, shared with the scenario tests.
#[cfg(test)]
pub mod fake {
    use std::collections::HashMap;
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::{Arc, Mutex, PoisonError};

    use super::{Association, Backend, Command, Update, answer};

    /// What `gio mime` prints on stderr when a desktop file does not load.
    pub const GIO_STDERR: &str =
        "gio: Failed to load info for handler \u{201c}papers.desktop\u{201d}";

    #[derive(Default)]
    struct State {
        associations: HashMap<String, Association>,
        changes: Vec<(String, String)>,
        failing_changes: bool,
        missing: bool,
    }

    /// Associations kept in memory. Clones share them.
    #[derive(Clone, Default)]
    pub struct FakeBackend(Arc<Mutex<State>>);

    impl FakeBackend {
        /// Register `applications` for `content_type`, the first as default.
        pub fn with_applications(self, content_type: &str, applications: &[&str]) -> Self {
            let association = Association {
                default: applications.first().map(|&id| id.to_owned()),
                applications: applications.iter().map(|&id| id.to_owned()).collect(),
            };
            self.state()
                .associations
                .insert(content_type.to_owned(), association);
            self
        }

        /// Fail every change the way `gio mime` does, with `GIO_STDERR`.
        pub fn with_failing_changes(self) -> Self {
            self.state().failing_changes = true;
            self
        }

        /// Fail every call the way a missing `gio` binary does.
        pub fn with_missing_tool(self) -> Self {
            self.state().missing = true;
            self
        }

        /// Every change received, as `(content type, application)`.
        pub fn changes(&self) -> Vec<(String, String)> {
            self.state().changes.clone()
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl Backend for FakeBackend {
        fn read(&self, content_type: &str) -> crate::Result<Association> {
            let state = self.state();
            if state.missing {
                return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into());
            }
            Ok(state
                .associations
                .get(content_type)
                .cloned()
                .unwrap_or_default())
        }

        fn set_default(&self, content_type: &str, application: &str) -> crate::Result<()> {
            let mut state = self.state();
            state
                .changes
                .push((content_type.to_owned(), application.to_owned()));
            if state.missing {
                return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into());
            }
            if state.failing_changes {
                return Err(GIO_STDERR.into());
            }
            let association = state
                .associations
                .entry(content_type.to_owned())
                .or_default();
            association.default = Some(application.to_owned());
            Ok(())
        }
    }

    /// A worker that the test thread runs by hand.
    ///
    /// GPUI's test scheduler rejects a wake from another thread, so a
    /// scenario answers the page's requests itself, with the worker's own
    /// `answer`.
    pub struct ManualWorker {
        backend: FakeBackend,
        requests: mpsc::Receiver<Command>,
        updates: async_channel::Sender<Update>,
    }

    impl ManualWorker {
        /// A worker on `backend`, and the channel ends `watch` would return.
        pub fn new(
            backend: FakeBackend,
        ) -> (Self, (SyncSender<Command>, async_channel::Receiver<Update>)) {
            let (commands, requests) = mpsc::sync_channel(1);
            let (updates, receiver) = async_channel::unbounded();
            let worker = Self {
                backend,
                requests,
                updates,
            };
            (worker, (commands, receiver))
        }

        /// Answer every request that is queued.
        pub fn answer_requests(&self) -> crate::Result<()> {
            while let Ok(command) = self.requests.try_recv() {
                self.updates
                    .try_send(answer(&self.backend, command))
                    .map_err(crate::Error::custom_from_err)?;
            }
            Ok(())
        }
    }
}

// endregion: --- Test Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::fake::{FakeBackend, GIO_STDERR};
    use super::*;

    #[test]
    fn test_services_default_apps_parse_association_reads_default_and_registered_apps() -> Result<()>
    {
        // -- Setup & Fixtures
        let output = "Default application for “application/pdf”: old.desktop\nRegistered applications:\n\told.desktop\n\tpapers.desktop\nRecommended applications:\n\told.desktop\n";

        // -- Exec
        let result = parse_association(output);

        // -- Check
        assert_eq!(result.default.as_deref(), Some("old.desktop"));
        assert_eq!(result.applications, ["old.desktop", "papers.desktop"]);

        Ok(())
    }

    #[test]
    fn test_services_default_apps_parse_association_without_default_keeps_registered_apps()
    -> Result<()> {
        // -- Setup & Fixtures
        let output = "No default applications for “text/plain”\nRegistered applications:\n\tnotes.desktop\nNo recommended applications\n";

        // -- Exec & Check
        assert_eq!(
            parse_association(output),
            Association {
                default: None,
                applications: vec!["notes.desktop".to_owned()],
            }
        );
        assert_eq!(
            parse_association("No default applications for “a/b”\nNo registered applications\n"),
            Association::default()
        );

        Ok(())
    }

    #[test]
    fn test_services_default_apps_set_default_web_sets_both_schemes_and_confirms() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::default()
            .with_applications("x-scheme-handler/https", &["old.desktop", "new.desktop"]);

        // -- Exec
        let (reading, error) = set_default(&backend, Category::Web, "new.desktop");

        // -- Check
        assert_eq!(error, None);
        assert_eq!(reading?.default.as_deref(), Some("new.desktop"));
        assert_eq!(
            backend.changes(),
            [
                (
                    "x-scheme-handler/https".to_owned(),
                    "new.desktop".to_owned()
                ),
                ("x-scheme-handler/http".to_owned(), "new.desktop".to_owned()),
            ]
        );

        Ok(())
    }

    #[test]
    fn test_services_default_apps_set_default_failed_change_keeps_default_and_hides_gio_output()
    -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::default()
            .with_applications("application/pdf", &["old.desktop", "papers.desktop"])
            .with_failing_changes();

        // -- Exec
        let (reading, error) = set_default(&backend, Category::Pdf, "papers.desktop");

        // -- Check
        assert_eq!(reading?.default.as_deref(), Some("old.desktop"));
        let error = error.ok_or("Should report the failed change")?.to_string();
        assert_eq!(error, CHANGE_FAILED);
        assert!(!error.contains(GIO_STDERR));

        Ok(())
    }

    #[test]
    fn test_services_default_apps_set_default_unconfirmed_change_is_reported() -> Result<()> {
        // -- Setup & Fixtures
        /// Accepts every change and applies none.
        struct Ignoring(FakeBackend);

        impl Backend for Ignoring {
            fn read(&self, content_type: &str) -> crate::Result<Association> {
                self.0.read(content_type)
            }

            fn set_default(&self, _: &str, _: &str) -> crate::Result<()> {
                Ok(())
            }
        }

        let backend = Ignoring(
            FakeBackend::default().with_applications("text/plain", &["old.desktop", "new.desktop"]),
        );

        // -- Exec
        let (reading, error) = set_default(&backend, Category::Text, "new.desktop");

        // -- Check
        assert_eq!(reading?.default.as_deref(), Some("old.desktop"));
        assert_eq!(
            error.map(|error| error.to_string()).as_deref(),
            Some(UNCONFIRMED)
        );

        Ok(())
    }

    #[test]
    fn test_services_default_apps_read_missing_gio_is_reported_as_not_installed() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::default().with_missing_tool();

        // -- Exec
        let reading = read(&backend, Category::Pdf);

        // -- Check
        assert_eq!(
            reading.err().map(|error| error.to_string()).as_deref(),
            Some(GIO_MISSING)
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    fn test_services_default_apps_watch_with_answers_each_command_in_order() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::default()
            .with_applications("application/pdf", &["old.desktop", "papers.desktop"]);
        let (commands, updates) = watch_with(backend)?;

        // -- Exec
        commands.send(Command::Read)?;
        let read = updates.recv_blocking()?;
        commands.send(Command::SetDefault {
            category: Category::Pdf,
            application: "papers.desktop".to_owned(),
        })?;
        let changed = updates.recv_blocking()?;

        // -- Check
        let Update::Read(readings) = read else {
            return Err("Should answer a read with every reading".into());
        };
        assert_eq!(
            readings
                .iter()
                .map(|(category, _)| *category)
                .collect::<Vec<_>>(),
            Category::ALL
        );
        let Update::Changed {
            category,
            reading,
            error,
        } = changed
        else {
            return Err("Should answer a change with its reading".into());
        };
        assert_eq!(category, Category::Pdf);
        assert_eq!(reading?.default.as_deref(), Some("papers.desktop"));
        assert_eq!(error, None);

        Ok(())
    }
}

// endregion: --- Tests
