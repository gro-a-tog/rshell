//! Backlight adapter: reads and writes /sys/class/backlight/<device>.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::Result;

/// Root of the backlight sysfs tree.
pub const BACKLIGHT_ROOT: &str = "/sys/class/backlight";

/// One backlight device discovered on the system.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BacklightDevice {
    pub name: String,
    pub max_brightness: u32,
    pub current: u32,
}

impl BacklightDevice {
    /// Percentage 0..=100, rounded.
    pub fn percentage(&self) -> u8 {
        if self.max_brightness == 0 {
            return 0;
        }
        let pct = (self.current as f64 / self.max_brightness as f64 * 100.0).round() as u8;
        pct.min(100)
    }
}

/// Backend for backlight reads and writes. Tests use a fake backend.
pub trait BacklightBackend: Send + Sync {
    /// List devices as (name, max_brightness, current).
    fn devices(&self) -> Vec<(String, u32, u32)>;
    /// Write a raw level to a device.
    fn write_level(&self, device: &str, level: u32) -> Result<()>;
}

/// Real sysfs backend.
pub struct SysfsBackend;

impl BacklightBackend for SysfsBackend {
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn devices(&self) -> Vec<(String, u32, u32)> {
        let dir = Path::new(BACKLIGHT_ROOT);
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                let max = read_u32(&path.join("max_brightness")).unwrap_or(0);
                let cur = read_u32(&path.join("brightness")).unwrap_or(0);
                if max > 0 {
                    out.push((name, max, cur));
                }
            }
        }
        out
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn write_level(&self, device: &str, level: u32) -> Result<()> {
        let path = Path::new(BACKLIGHT_ROOT).join(device).join("brightness");
        match fs::write(path, level.to_string()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                set_session_brightness(device, level).map_err(|error| {
                    format!("Backlight access denied and logind could not set it: {error}").into()
                })
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// Let logind authenticate the desktop session and write the backlight.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
fn set_session_brightness(device: &str, level: u32) -> zbus::Result<()> {
    let connection = zbus::blocking::connection::Builder::system()?
        .method_timeout(std::time::Duration::from_secs(2))
        .build()?;
    // "auto" resolves a process started by the user manager to its display session.
    let session = zbus::blocking::Proxy::new(
        &connection,
        "org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        "org.freedesktop.login1.Session",
    )?;
    session.call("SetBrightness", &("backlight", device, level))
}

/// Shared backend handle.
pub type SharedBackend = Arc<dyn BacklightBackend>;

/// Discover backlight devices using the given backend.
pub fn discover_with(backend: &dyn BacklightBackend) -> Vec<BacklightDevice> {
    backend
        .devices()
        .into_iter()
        .map(|(name, max_brightness, current)| BacklightDevice {
            name,
            max_brightness,
            current,
        })
        .collect()
}

/// Convert a percentage to a raw level for a device.
pub fn percentage_to_level(device: &BacklightDevice, pct: u8) -> u32 {
    if device.max_brightness == 0 {
        return 0;
    }
    ((u64::from(pct.min(100)) * u64::from(device.max_brightness)) / 100) as u32
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
fn read_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::sync::{Mutex, PoisonError};

    #[test]
    fn test_services_backlight_percentage_rounds() -> Result<()> {
        // -- Setup & Fixtures
        let dev = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 1000,
            current: 500,
        };

        // -- Exec & Check
        assert_eq!(dev.percentage(), 50);

        Ok(())
    }

    #[test]
    fn test_services_backlight_percentage_zero_max_returns_zero() -> Result<()> {
        // -- Setup & Fixtures
        let dev = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 0,
            current: 0,
        };

        // -- Exec & Check
        assert_eq!(dev.percentage(), 0);

        Ok(())
    }

    #[test]
    fn test_services_backlight_percentage_bounds() -> Result<()> {
        // -- Setup & Fixtures
        let dev = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 100,
            current: 100,
        };
        let dev2 = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 100,
            current: 0,
        };

        // -- Exec & Check
        assert_eq!(dev.percentage(), 100);
        assert_eq!(dev2.percentage(), 0);

        Ok(())
    }

    #[test]
    fn test_services_backlight_percentage_to_level_clamps_to_max() -> Result<()> {
        // -- Setup & Fixtures
        let dev = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 960,
            current: 0,
        };

        // -- Exec & Check
        assert_eq!(percentage_to_level(&dev, 50), 480);
        assert_eq!(percentage_to_level(&dev, 100), 960);
        assert_eq!(percentage_to_level(&dev, 0), 0);

        Ok(())
    }

    #[test]
    fn test_services_backlight_discover_with_no_device_reports_empty_list() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(Vec::new());

        // -- Exec & Check
        assert!(discover_with(&*backend).is_empty());

        Ok(())
    }

    #[test]
    fn test_services_backlight_write_level_error_is_reported() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend {
            devices: vec![("test".to_owned(), 100, 50)],
            writes: Mutex::new(Vec::new()),
            fail_write: true,
        };

        // -- Exec & Check
        assert!(backend.write_level("test", 10).is_err());

        Ok(())
    }

    // -- Test Support

    struct FakeBackend {
        devices: Vec<(String, u32, u32)>,
        writes: Mutex<Vec<(String, u32)>>,
        fail_write: bool,
    }

    impl FakeBackend {
        fn new(devices: Vec<(String, u32, u32)>) -> Arc<Self> {
            Arc::new(Self {
                devices,
                writes: Mutex::new(Vec::new()),
                fail_write: false,
            })
        }
    }

    impl BacklightBackend for FakeBackend {
        fn devices(&self) -> Vec<(String, u32, u32)> {
            self.devices.clone()
        }
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
        fn write_level(&self, device: &str, level: u32) -> crate::Result<()> {
            if self.fail_write {
                return Err("permission denied".into());
            }
            self.writes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((device.to_owned(), level));
            Ok(())
        }
    }
}

// endregion: --- Tests
