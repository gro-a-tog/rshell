//! Keeps what the shell logs while tests run, so a test can check what was
//! reported.
//!
//! The tests of one binary share one logger and run in parallel, so a test
//! looks for a text that only its own records carry.

use std::sync::{Mutex, Once, PoisonError};

use log::{Level, LevelFilter, Log, Metadata, Record};

/// The warnings and errors rshell has logged since [`start`].
static RECORDS: Mutex<Vec<(Level, String)>> = Mutex::new(Vec::new());

static KEEPER: Keeper = Keeper;

/// The logger that keeps the records.
struct Keeper;

impl Log for Keeper {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= Level::Warn && metadata.target().starts_with("rshell")
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            RECORDS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((record.level(), record.args().to_string()));
        }
    }

    fn flush(&self) {}
}

/// Start keeping the warnings and errors rshell logs. Call it before the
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
    RECORDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(level, message)| *level == Level::Warn && message.contains(text))
        .map(|(_, message)| message.clone())
        .collect()
}
