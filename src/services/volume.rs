//! Volume adapter: reads and writes default sink volume via wpctl.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::Result;

/// Maximum time a wpctl child may run before it is abandoned.
pub const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// One volume reading.
#[derive(Clone, Debug, PartialEq)]
pub struct VolumeReading {
    pub volume: f64, // 0.0..=1.0+ (wpctl can exceed 1.0)
    pub muted: bool,
}

impl VolumeReading {
    pub fn percentage(&self) -> u8 {
        (self.volume * 100.0).round().clamp(0.0, 100.0) as u8
    }
}

/// Parse the output of `wpctl get-volume`.
pub fn parse_reading(text: &str) -> Result<VolumeReading> {
    let text = text.trim();
    let muted = text.contains("[MUTED]");
    let vol_str = text.split_whitespace().nth(1).ok_or("no volume value")?;
    let volume: f64 = vol_str.parse().map_err(|_| "bad volume")?;
    Ok(VolumeReading { volume, muted })
}

/// Backend for volume commands. Tests use a fake backend.
pub trait VolumeBackend: Send + Sync {
    /// Run a wpctl argument list and return stdout.
    fn run(&self, args: &[String]) -> Result<String>;
}

/// Run a child process with a deadline.
///
/// The child handle is kept. On deadline the child is killed and reaped, so
/// no process and no reader thread survives the call.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
pub fn run_bounded(program: &str, args: &[String], timeout: Duration) -> Result<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let out_handle = read_to_end_on_thread(
        crate::services::thread_name::CHILD_STDOUT,
        child.stdout.take(),
    );
    let err_handle = read_to_end_on_thread(
        crate::services::thread_name::CHILD_STDERR,
        child.stderr.take(),
    );
    let (out_handle, err_handle) = match (out_handle, err_handle) {
        (Ok(out_handle), Ok(err_handle)) => (out_handle, err_handle),
        (Err(error), _) | (_, Err(error)) => {
            // Killing the child closes its pipes, so a reader that started ends.
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.into());
        }
    };

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
    };

    match status {
        Some(status) if status.success() => {
            let out = out_handle.and_then(|h| h.join().ok()).unwrap_or_default();
            Ok(String::from_utf8_lossy(&out).to_string())
        }
        Some(_) => {
            let err = err_handle.and_then(|h| h.join().ok()).unwrap_or_default();
            Err(String::from_utf8_lossy(&err).to_string().into())
        }
        None => Err(format!("{program} timed out").into()),
    }
}

/// Read a child pipe to its end on a named thread.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
fn read_to_end_on_thread(
    name: &str,
    pipe: Option<impl Read + Send + 'static>,
) -> std::io::Result<Option<std::thread::JoinHandle<Vec<u8>>>> {
    pipe.map(|pipe| {
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let mut buf = Vec::new();
                let mut reader = std::io::BufReader::new(pipe);
                let _ = reader.read_to_end(&mut buf);
                buf
            })
    })
    .transpose()
}

/// Real backend that runs wpctl with a bounded child lifetime.
pub struct WpctlBackend;

impl VolumeBackend for WpctlBackend {
    fn run(&self, args: &[String]) -> Result<String> {
        run_bounded("wpctl", args, COMMAND_TIMEOUT)
    }
}

/// Read default sink volume using the given backend.
pub fn read_default_with(backend: &dyn VolumeBackend) -> Result<VolumeReading> {
    let text = backend.run(&["get-volume".to_owned(), "@DEFAULT_AUDIO_SINK@".to_owned()])?;
    parse_reading(&text)
}

/// Set default sink volume to a percentage.
pub fn set_percentage(backend: &dyn VolumeBackend, pct: u8) -> Result<()> {
    let pct = pct.min(100);
    backend
        .run(&[
            "set-volume".to_owned(),
            "@DEFAULT_AUDIO_SINK@".to_owned(),
            format!("{pct}%"),
        ])
        .map(|_| ())
}

/// Shared backend handle for the worker.
pub type SharedBackend = Arc<dyn VolumeBackend>;

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::sync::{Mutex, PoisonError};

    #[test]
    fn test_services_volume_percentage_clamps() -> Result<()> {
        // -- Setup & Fixtures
        let r = VolumeReading {
            volume: 0.5,
            muted: false,
        };
        let r2 = VolumeReading {
            volume: 1.5,
            muted: false,
        };
        let r3 = VolumeReading {
            volume: 0.0,
            muted: true,
        };

        // -- Exec & Check
        assert_eq!(r.percentage(), 50);
        assert_eq!(r2.percentage(), 100);
        assert_eq!(r3.percentage(), 0);

        Ok(())
    }

    #[test]
    fn test_services_volume_parse_reading_handles_mute_marker() -> Result<()> {
        // -- Exec & Check
        let r = parse_reading("Volume: 0.42 [MUTED]")?;
        assert_eq!(r.volume, 0.42);
        assert!(r.muted);
        let r2 = parse_reading("Volume: 0.80")?;
        assert_eq!(r2.volume, 0.80);
        assert!(!r2.muted);

        Ok(())
    }

    #[test]
    fn test_services_volume_parse_reading_rejects_bad_input() -> Result<()> {
        // -- Exec & Check
        assert!(parse_reading("Volume:").is_err());
        assert!(parse_reading("").is_err());
        assert!(parse_reading("Volume: abc").is_err());

        Ok(())
    }

    #[test]
    fn test_services_volume_read_default_with_reports_unavailable() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(None, false);

        // -- Exec & Check
        assert!(read_default_with(&*backend).is_err());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
    fn test_services_volume_set_percentage_failed_write_reports_error() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(Some("Volume: 0.50"), true);

        // -- Exec & Check
        assert!(set_percentage(&*backend, 60).is_err());
        assert_eq!(
            backend
                .write_log
                .lock()
                .map_err(|err| err.to_string())?
                .len(),
            1
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
    fn test_services_volume_run_bounded_kills_and_reaps_child_on_deadline() -> Result<()> {
        // -- Setup & Fixtures
        // The fixture child records its pid, then sleeps. The runner must
        // kill and reap it, so the pid must be gone after the deadline.
        let pid_file =
            std::env::temp_dir().join(format!("rshell-bounded-child-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let args = vec![
            "-c".to_owned(),
            format!("echo $$ > {}; exec sleep 30", pid_file.display()),
        ];

        // -- Exec
        let result = run_bounded("sh", &args, std::time::Duration::from_millis(300));

        // -- Check
        assert!(result.is_err(), "slow child should time out");
        let pid = std::fs::read_to_string(&pid_file)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let _ = std::fs::remove_file(&pid_file);
        assert!(!pid.is_empty(), "fixture did not record a pid");
        let proc_path = format!("/proc/{pid}");
        assert!(
            !std::path::Path::new(&proc_path).exists(),
            "slow child {pid} still alive after deadline"
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
    fn test_services_volume_set_percentage_successful_write_reaches_backend() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(Some("Volume: 0.50"), false);

        // -- Exec
        set_percentage(&*backend, 60)?;

        // -- Check
        assert_eq!(
            backend.write_log.lock().map_err(|err| err.to_string())?[0],
            "set-volume @DEFAULT_AUDIO_SINK@ 60%"
        );

        Ok(())
    }

    // -- Test Support

    struct FakeBackend {
        read_value: Mutex<Option<String>>,
        write_log: Mutex<Vec<String>>,
        fail_write: bool,
    }

    impl FakeBackend {
        fn new(read_value: Option<&str>, fail_write: bool) -> Arc<Self> {
            Arc::new(Self {
                read_value: Mutex::new(read_value.map(str::to_owned)),
                write_log: Mutex::new(Vec::new()),
                fail_write,
            })
        }
    }

    impl VolumeBackend for FakeBackend {
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
        fn run(&self, args: &[String]) -> crate::Result<String> {
            match args.first().map(String::as_str) {
                Some("get-volume") => self
                    .read_value
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone()
                    .ok_or_else(|| "no sink".into()),
                Some("set-volume") => {
                    self.write_log
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(args.join(" "));
                    if self.fail_write {
                        Err("write denied".into())
                    } else {
                        Ok(String::new())
                    }
                }
                _ => Err("unknown command".into()),
            }
        }
    }
}

// endregion: --- Tests
