//! Volume adapter: reads and writes default sink volume via wpctl.
//!
#![allow(dead_code)]

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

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
pub fn parse_reading(text: &str) -> Result<VolumeReading, String> {
    let text = text.trim();
    let muted = text.contains("[MUTED]");
    let vol_str = text.split_whitespace().nth(1).ok_or("no volume value")?;
    let volume: f64 = vol_str.parse().map_err(|_| "bad volume".to_string())?;
    Ok(VolumeReading { volume, muted })
}

/// Backend for volume commands. Tests use a fake backend.
pub trait VolumeBackend: Send + Sync {
    /// Run a wpctl argument list and return stdout.
    fn run(&self, args: &[String]) -> Result<String, String>;
}

/// Run a child process with a deadline.
///
/// The child handle is kept. On deadline the child is killed and reaped, so
/// no process and no reader thread survives the call.
pub fn run_bounded(program: &str, args: &[String], timeout: Duration) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_handle = stdout.map(|pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut reader = std::io::BufReader::new(pipe);
            let _ = reader.read_to_end(&mut buf);
            buf
        })
    });
    let err_handle = stderr.map(|pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut reader = std::io::BufReader::new(pipe);
            let _ = reader.read_to_end(&mut buf);
            buf
        })
    });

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
                return Err(error.to_string());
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
            Err(String::from_utf8_lossy(&err).to_string())
        }
        None => Err(format!("{program} timed out")),
    }
}

/// Real backend that runs wpctl with a bounded child lifetime.
pub struct WpctlBackend;

impl VolumeBackend for WpctlBackend {
    fn run(&self, args: &[String]) -> Result<String, String> {
        run_bounded("wpctl", args, COMMAND_TIMEOUT)
    }
}

/// Read default sink volume.
pub fn read_default() -> Result<VolumeReading, String> {
    read_default_with(&WpctlBackend)
}

/// Read default sink volume using the given backend.
pub fn read_default_with(backend: &dyn VolumeBackend) -> Result<VolumeReading, String> {
    let text = backend.run(&["get-volume".to_owned(), "@DEFAULT_AUDIO_SINK@".to_owned()])?;
    parse_reading(&text)
}

/// Set default sink volume to a percentage.
pub fn set_percentage(backend: &dyn VolumeBackend, pct: u8) -> Result<(), String> {
    let pct = pct.min(100);
    backend
        .run(&[
            "set-volume".to_owned(),
            "@DEFAULT_AUDIO_SINK@".to_owned(),
            format!("{}%", pct),
        ])
        .map(|_| ())
}

/// Shared backend handle for the worker.
pub type SharedBackend = Arc<dyn VolumeBackend>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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
        fn run(&self, args: &[String]) -> Result<String, String> {
            match args.first().map(String::as_str) {
                Some("get-volume") => self
                    .read_value
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or_else(|| "no sink".to_owned()),
                Some("set-volume") => {
                    self.write_log.lock().unwrap().push(args.join(" "));
                    if self.fail_write {
                        Err("write denied".to_owned())
                    } else {
                        Ok(String::new())
                    }
                }
                _ => Err("unknown command".to_owned()),
            }
        }
    }

    #[test]
    fn percentage_clamps() {
        let r = VolumeReading {
            volume: 0.5,
            muted: false,
        };
        assert_eq!(r.percentage(), 50);
        let r2 = VolumeReading {
            volume: 1.5,
            muted: false,
        };
        assert_eq!(r2.percentage(), 100);
        let r3 = VolumeReading {
            volume: 0.0,
            muted: true,
        };
        assert_eq!(r3.percentage(), 0);
    }

    #[test]
    fn parse_reading_handles_mute_marker() {
        let r = parse_reading("Volume: 0.42 [MUTED]").unwrap();
        assert_eq!(r.volume, 0.42);
        assert!(r.muted);
        let r2 = parse_reading("Volume: 0.80").unwrap();
        assert_eq!(r2.volume, 0.80);
        assert!(!r2.muted);
    }

    #[test]
    fn parse_reading_rejects_bad_input() {
        assert!(parse_reading("Volume:").is_err());
        assert!(parse_reading("").is_err());
        assert!(parse_reading("Volume: abc").is_err());
    }

    #[test]
    fn read_default_reports_unavailable() {
        let backend = FakeBackend::new(None, false);
        assert!(read_default_with(&*backend).is_err());
    }

    #[test]
    fn failed_write_reports_error() {
        let backend = FakeBackend::new(Some("Volume: 0.50"), true);
        assert!(set_percentage(&*backend, 60).is_err());
        assert_eq!(backend.write_log.lock().unwrap().len(), 1);
    }

    #[test]
    fn bounded_child_is_killed_and_reaped_on_deadline() {
        // The fixture child records its pid, then sleeps. The runner must
        // kill and reap it, so the pid must be gone after the deadline.
        let pid_file =
            std::env::temp_dir().join(format!("rshell-bounded-child-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let args = vec![
            "-c".to_owned(),
            format!("echo $$ > {}; exec sleep 30", pid_file.display()),
        ];
        let result = run_bounded("sh", &args, std::time::Duration::from_millis(300));
        assert!(result.is_err(), "slow child should time out");
        let pid = std::fs::read_to_string(&pid_file)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let _ = std::fs::remove_file(&pid_file);
        assert!(!pid.is_empty(), "fixture did not record a pid");
        let proc_path = format!("/proc/{}", pid);
        assert!(
            !std::path::Path::new(&proc_path).exists(),
            "slow child {pid} still alive after deadline"
        );
    }

    #[test]
    fn successful_write_reaches_backend() {
        let backend = FakeBackend::new(Some("Volume: 0.50"), false);
        set_percentage(&*backend, 60).unwrap();
        assert_eq!(
            backend.write_log.lock().unwrap()[0],
            "set-volume @DEFAULT_AUDIO_SINK@ 60%"
        );
    }
}
