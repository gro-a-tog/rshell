//! Runtime diagnostics through the `log` facade.
//!
//! `env_logger` writes the records to stderr. `RUST_LOG` replaces the default
//! filter, for example `RUST_LOG=rshell=debug`.
//!
//! The logger is also where rshell learns that its display is gone.
//! `wayland-backend` logs an error when a Wayland connection fails for good:
//! the compositor exited, or it ended the connection with a protocol error.
//! For the connection GPUI holds, that record is the only notice rshell gets.
//! After a protocol error GPUI goes on polling the dead socket, and
//! `wayland-backend` logs the error again on every pass, about 50,000 times a
//! second. [`DisplayWatch`] ends rshell at the first such record.
//!
//! `wayland-backend` hands the record to the `log` crate only when it is
//! built with its `log` feature, and prints it to stderr otherwise, where the
//! watch cannot read it. `Cargo.toml` asks for the feature, so that the watch
//! does not depend on GPUI asking for it. The tests take the record from the
//! backend itself, so they fail when an update gives it another target,
//! level, or wording.

use std::thread::ThreadId;

use env_logger::{Builder, Env};
use log::{Level, LevelFilter, Log, Metadata, Record, error};

/// The status rshell exits with when its display is gone.
const LOST_DISPLAY_STATUS: i32 = 1;

/// How a connection's fatal error starts, in the words of
/// `wayland_backend::client::WaylandError`: the socket failed, or the
/// compositor reported a protocol error.
const LOSS_PREFIXES: [&str; 2] = ["Io error: ", "Protocol error "];

/// Installs the global logger.
///
/// Without `RUST_LOG`, the filter is `warn,rshell=info`: other crates report
/// warnings and errors, and rshell also reports lifecycle events.
///
/// Call this once, at the start of `main`, before anything logs, and on the
/// thread that will run GPUI: a lost display is taken from that thread's
/// records.
///
/// # Panics
///
/// Panics if a global logger is already installed.
pub fn init() {
    let logger = Builder::from_env(Env::default().default_filter_or("warn,rshell=info")).build();
    // The watch reads the error whatever `RUST_LOG` leaves out.
    let max_level = logger.filter().max(LevelFilter::Error);
    let watch = DisplayWatch {
        inner: logger,
        display_thread: std::thread::current().id(),
        on_loss: exit_without_display,
    };
    if let Err(error) = log::set_boxed_logger(Box::new(watch)) {
        panic!("logging::init should be called once: {error}");
    }
    log::set_max_level(max_level);
}

/// A logger that passes each record on to `inner`, except the one that says
/// the display connection failed: it calls `on_loss` with that record's text.
struct DisplayWatch<L, F> {
    inner: L,

    /// The thread that runs GPUI, the only one that reads GPUI's connection.
    /// rshell's helpers hold connections of their own on worker threads, and
    /// a helper that loses its connection stops alone.
    display_thread: ThreadId,

    on_loss: F,
}

impl<L, F> Log for DisplayWatch<L, F>
where
    L: Log,
    F: Fn(&str) + Send + Sync,
{
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.inner.enabled(metadata) || is_connection_error(metadata)
    }

    fn log(&self, record: &Record<'_>) {
        let on_display_thread = std::thread::current().id() == self.display_thread;
        match lost_display(record, on_display_thread) {
            Some(cause) => (self.on_loss)(&cause),
            None => self.inner.log(record),
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

// region:    --- Support

/// Whether `metadata` belongs to an error from the part of `wayland-backend`
/// that holds client connections, whichever of its two backends is built.
fn is_connection_error(metadata: &Metadata<'_>) -> bool {
    let target = metadata.target();
    metadata.level() == Level::Error
        && target.starts_with("wayland_backend::")
        && target.ends_with("::client_impl")
}

/// The cause, when `record` says that the display connection failed for
/// good. Only a record logged on the thread that runs GPUI is about GPUI's
/// connection.
fn lost_display(record: &Record<'_>, on_display_thread: bool) -> Option<String> {
    if !on_display_thread || !is_connection_error(record.metadata()) {
        return None;
    }
    let cause = record.args().to_string();
    LOSS_PREFIXES
        .iter()
        .any(|prefix| cause.starts_with(prefix))
        .then_some(cause)
}

/// Reports the loss in one line and ends rshell with a failure status. A
/// shell without a display has nothing left to do, and whoever started it can
/// start it again. It does not return to GPUI, whose loop would spin.
fn exit_without_display(cause: &str) {
    error!("lost the display connection, so rshell exits: {cause}");
    log::logger().flush();
    // The exit tears the renderer down against a display that is gone, and
    // the errors of that would follow the line above.
    log::set_max_level(LevelFilter::Off);
    // The exit drops nothing, so the command server cannot remove its socket
    // file itself.
    crate::services::command_server::remove_served_socket();
    std::process::exit(LOST_DISPLAY_STATUS);
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>; // For tests.

    use std::{
        io::Write,
        os::unix::net::UnixStream,
        sync::{Arc, Mutex, PoisonError},
    };

    use wayland_client::{Connection, backend::WaylandError};

    use super::*;
    use crate::services::test_log::{self, Logged};

    const BACKEND_TARGET: &str = "wayland_backend::sys::client_impl";

    /// `wl_display.error.implementation`, the one error about the display
    /// object that libwayland reports as a protocol error. It reports the
    /// others as errors of the socket.
    const IMPLEMENTATION: u32 = 3;

    #[test]
    fn test_logging_display_watch_log_closed_socket_reports_the_loss() -> Result<()> {
        // -- Setup & Fixtures
        // A socket pair stands in for the compositor, so no display is used.
        let (client, compositor) = UnixStream::pair()?;
        let connection = Connection::from_socket(client)?;
        drop(compositor);
        let (watch, kept, losses) = watch();

        // -- Exec
        let (error, logged) = lose(&connection, &watch)?;

        // -- Check
        assert!(matches!(error, WaylandError::Io(_)), "{error}");
        let text = error.to_string();
        assert_eq!(
            *lock(&losses),
            [text.as_str()],
            "Should report the loss from what wayland-backend logged: {logged:?}"
        );
        // The watch takes the record, so the log shows the loss once.
        assert!(!lock(&kept).contains(&text));

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    fn test_logging_display_watch_log_protocol_error_reports_the_loss() -> Result<()> {
        // -- Setup & Fixtures
        let (client, mut compositor) = UnixStream::pair()?;
        let connection = Connection::from_socket(client)?;
        compositor.write_all(&display_error(IMPLEMENTATION, "gone"))?;
        let (watch, kept, losses) = watch();

        // -- Exec
        let (error, logged) = lose(&connection, &watch)?;
        // GPUI polls the dead connection again, and the error is logged again.
        let (_, logged_again) = lose(&connection, &watch)?;

        // -- Check
        assert!(matches!(error, WaylandError::Protocol(_)), "{error}");
        let text = error.to_string();
        assert!(text.starts_with("Protocol error 3 on object wl_display@1"));
        assert_eq!(
            *lock(&losses),
            [text.as_str(), text.as_str()],
            "Should report the loss from what wayland-backend logged: \
             {logged:?}, and then {logged_again:?}"
        );
        // Only what libwayland prints about the error passes through.
        assert!(!lock(&kept).contains(&text));

        Ok(())
    }

    #[test]
    fn test_logging_display_watch_log_other_records_pass_through() -> Result<()> {
        // -- Setup & Fixtures
        let (watch, kept, losses) = watch();
        let records = [
            // Another error of the backend, which leaves the connection open.
            (
                Level::Error,
                BACKEND_TARGET,
                "Unknown event opcode 9 for interface wl_seat.",
            ),
            // What libwayland prints, which the backend passes on.
            (
                Level::Error,
                "wayland_backend",
                "Protocol error: not a connection's error",
            ),
            (Level::Warn, BACKEND_TARGET, "Io error: only a warning"),
            (
                Level::Error,
                "rshell::app",
                "Io error: Broken pipe (os error 32)",
            ),
        ];

        // -- Exec
        for (level, target, text) in records {
            watch.log(&record(level, target, format_args!("{text}")));
        }

        // -- Check
        assert!(lock(&losses).is_empty());
        assert_eq!(*lock(&kept), records.map(|(_, _, text)| text.to_owned()));

        Ok(())
    }

    #[test]
    fn test_logging_lost_display_worker_thread_keeps_the_shell() -> Result<()> {
        // -- Setup & Fixtures
        let text = "Io error: Broken pipe (os error 32)";
        let args = format_args!("{text}");
        let record = record(Level::Error, BACKEND_TARGET, args);

        // -- Exec
        let on_worker = lost_display(&record, false);
        let on_display_thread = lost_display(&record, true);

        // -- Check
        // A helper's own connection failed, which is not the display.
        assert_eq!(on_worker, None);
        assert_eq!(on_display_thread.as_deref(), Some(text));

        Ok(())
    }

    #[test]
    fn test_logging_display_watch_enabled_connection_error_whatever_the_filter() -> Result<()> {
        // -- Setup & Fixtures
        let (watch, _kept, _losses) = watch();
        let metadata = |level, target| Metadata::builder().level(level).target(target).build();

        // -- Check
        // The logger behind the watch takes nothing, as with `RUST_LOG=off`.
        assert!(watch.enabled(&metadata(Level::Error, BACKEND_TARGET)));
        assert!(watch.enabled(&metadata(Level::Error, "wayland_backend::rs::client_impl")));
        assert!(!watch.enabled(&metadata(Level::Warn, BACKEND_TARGET)));
        assert!(!watch.enabled(&metadata(Level::Error, "rshell::app")));

        Ok(())
    }

    // -- Test Support

    type Texts = Arc<Mutex<Vec<String>>>;

    /// A logger that keeps the text of each record `log` hands it, and is
    /// enabled for none, so only the watch decides what `enabled` says.
    struct Keeper(Texts);

    impl Log for Keeper {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            false
        }

        fn log(&self, record: &Record<'_>) {
            lock(&self.0).push(record.args().to_string());
        }

        fn flush(&self) {}
    }

    /// A watch for this thread, the records it passed on, and the losses it
    /// reported.
    fn watch() -> (
        DisplayWatch<Keeper, impl Fn(&str) + Send + Sync>,
        Texts,
        Texts,
    ) {
        let kept = Texts::default();
        let losses = Texts::default();
        let watch = DisplayWatch {
            inner: Keeper(kept.clone()),
            display_thread: std::thread::current().id(),
            on_loss: {
                let losses = losses.clone();
                move |cause: &str| lock(&losses).push(cause.to_owned())
            },
        };
        (watch, kept, losses)
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    fn lock(texts: &Texts) -> std::sync::MutexGuard<'_, Vec<String>> {
        texts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record<'a>(level: Level, target: &'a str, args: std::fmt::Arguments<'a>) -> Record<'a> {
        Record::builder()
            .level(level)
            .target(target)
            .args(args)
            .build()
    }

    /// Reads `connection` until it fails, and hands `watch` what
    /// `wayland-backend` logged about that on this thread, as the logger of a
    /// running shell gets it. Returns the error and the records.
    ///
    /// The records are the backend's own. An update that logs the error under
    /// another target, at another level, in other words, or not through the
    /// `log` crate, therefore reaches the watch as it would in the shell.
    fn lose(connection: &Connection, watch: &impl Log) -> Result<(WaylandError, Vec<Logged>)> {
        let (error, logged) = test_log::logged_during(|| read_error(connection));
        for logged in &logged {
            watch.log(&record(
                logged.level,
                &logged.target,
                format_args!("{}", logged.text),
            ));
        }
        Ok((error?, logged))
    }

    /// The error `connection` fails with once it reads what its socket holds.
    fn read_error(connection: &Connection) -> Result<WaylandError> {
        let guard = connection
            .prepare_read()
            .ok_or("Should have no event queued")?;
        let error = guard.read().err().ok_or("Should fail to read")?;
        Ok(error)
    }

    /// The bytes of a `wl_display.error` event about the display object, as
    /// a compositor sends it before it closes the connection.
    fn display_error(code: u32, message: &str) -> Vec<u8> {
        const DISPLAY: u32 = 1;
        const ERROR_OPCODE: u32 = 0;
        let mut text = message.as_bytes().to_vec();
        text.push(0);
        let text_len = text.len() as u32;
        text.resize(text.len().next_multiple_of(4), 0);
        let size = (5 * 4 + text.len()) as u32;
        [DISPLAY, size << 16 | ERROR_OPCODE, DISPLAY, code, text_len]
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .chain(text)
            .collect()
    }
}

// endregion: --- Tests
