//! Keeps what is logged while tests run, so a test can check what was
//! reported.
//!
//! The tests of one binary share one logger and run in parallel, so a test
//! looks for a text that only its own records carry, or for what its own
//! thread logged.

use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::thread::ThreadId;

use log::{Level, LevelFilter, Log, Metadata, Record};

/// A warning or an error that rshell or a crate it uses logged.
#[derive(Clone, Debug)]
pub struct Logged {
    pub level: Level,
    pub target: String,
    pub text: String,

    /// The thread that logged it.
    thread: ThreadId,
}

/// The warnings and errors logged since [`start`].
static RECORDS: Mutex<Vec<Logged>> = Mutex::new(Vec::new());

static KEEPER: Keeper = Keeper;

/// The logger that keeps the records.
struct Keeper;

impl Log for Keeper {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= Level::Warn
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            let logged = Logged {
                level: record.level(),
                target: record.target().to_owned(),
                text: record.args().to_string(),
                thread: std::thread::current().id(),
            };
            records().push(logged);
        }
    }

    fn flush(&self) {}
}

/// Start keeping the warnings and errors that are logged. Call it before the
/// code under test runs. Calling it again changes nothing.
pub fn start() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        // No test installs another logger, so the records are kept.
        if log::set_logger(&KEEPER).is_ok() {
            log::set_max_level(LevelFilter::Warn);
        }
    });
}

/// The warnings logged since [`start`] whose text contains `text`, oldest
/// first.
pub fn warnings_with(text: &str) -> Vec<String> {
    records()
        .iter()
        .filter(|logged| logged.level == Level::Warn && logged.text.contains(text))
        .map(|logged| logged.text.clone())
        .collect()
}

/// Runs `work`, and returns its value with the warnings and errors that the
/// calling thread logged meanwhile, oldest first. It calls [`start`] first.
pub fn logged_during<T>(work: impl FnOnce() -> T) -> (T, Vec<Logged>) {
    start();
    let before = records().len();
    let value = work();
    let thread = std::thread::current().id();
    let logged = records()[before..]
        .iter()
        .filter(|logged| logged.thread == thread)
        .cloned()
        .collect();
    (value, logged)
}

// region:    --- Support

#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn records() -> MutexGuard<'static, Vec<Logged>> {
    RECORDS.lock().unwrap_or_else(PoisonError::into_inner)
}

// endregion: --- Support
