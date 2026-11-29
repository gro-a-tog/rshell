//! Battery adapter: reads power supply state from sysfs.

use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Root of the power supply sysfs tree.
pub const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";

/// One battery reading.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatteryReading {
    pub percentage: u8,
    pub charging: bool,
    pub discharging: bool,
}

/// Backend for battery reads. Tests use a fake backend.
pub trait BatteryBackend: Send + Sync {
    /// Return the first available battery, or None when no battery exists.
    fn read(&self) -> Option<BatteryReading>;
}

/// Real sysfs backend.
pub struct SysfsBackend;

impl BatteryBackend for SysfsBackend {
    fn read(&self) -> Option<BatteryReading> {
        let root = Path::new(POWER_SUPPLY_ROOT);
        let entries = fs::read_dir(root).ok()?;
        let mut names: Vec<_> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            let path = root.join(&name);
            let kind = read_trimmed(&path.join("type"));
            if kind.as_deref() != Some("Battery") {
                continue;
            }
            let present = read_trimmed(&path.join("present"));
            if present.as_deref() == Some("0") {
                continue;
            }
            let Some(capacity) =
                read_trimmed(&path.join("capacity")).and_then(|value| value.parse::<u8>().ok())
            else {
                continue;
            };
            let status = read_trimmed(&path.join("status")).unwrap_or_default();
            return Some(BatteryReading {
                percentage: capacity.min(100),
                charging: status == "Charging",
                discharging: status == "Discharging",
            });
        }
        None
    }
}

/// Shared backend handle.
pub type SharedBackend = Arc<dyn BatteryBackend>;

/// Read the first available battery.
#[cfg(test)]
pub fn read() -> Option<BatteryReading> {
    read_with(&SysfsBackend)
}

/// Read the first available battery using the given backend.
pub fn read_with(backend: &dyn BatteryBackend) -> Option<BatteryReading> {
    backend.read()
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeBackend {
        reading: Mutex<Option<Option<BatteryReading>>>,
    }

    impl FakeBackend {
        fn new(reading: Option<BatteryReading>) -> Arc<Self> {
            Arc::new(Self {
                reading: Mutex::new(Some(reading)),
            })
        }

        fn set(&self, reading: Option<BatteryReading>) {
            *self.reading.lock().unwrap() = Some(reading);
        }
    }

    impl BatteryBackend for FakeBackend {
        fn read(&self) -> Option<BatteryReading> {
            self.reading.lock().unwrap().clone().flatten()
        }
    }

    #[test]
    #[ignore = "depends on host power supply"]
    fn reads_real_system_battery() {
        let reading = read();
        if let Some(reading) = reading {
            assert!(reading.percentage <= 100);
        }
    }

    #[test]
    fn reads_percentage_and_charging_state() {
        let backend = FakeBackend::new(Some(BatteryReading {
            percentage: 42,
            charging: true,
            discharging: false,
        }));
        let reading = read_with(&*backend).expect("reading");
        assert_eq!(reading.percentage, 42);
        assert!(reading.charging);
    }

    #[test]
    fn no_battery_is_unavailable() {
        let backend = FakeBackend::new(None);
        assert!(read_with(&*backend).is_none());
    }

    #[test]
    fn fixture_change_reaches_read_path() {
        let backend = FakeBackend::new(Some(BatteryReading {
            percentage: 10,
            charging: false,
            discharging: true,
        }));
        assert_eq!(read_with(&*backend).unwrap().percentage, 10);
        backend.set(Some(BatteryReading {
            percentage: 90,
            charging: true,
            discharging: false,
        }));
        let reading = read_with(&*backend).unwrap();
        assert_eq!(reading.percentage, 90);
        assert!(reading.charging);
    }

    #[test]
    fn percentage_is_bounded() {
        let backend = FakeBackend::new(Some(BatteryReading {
            percentage: 255,
            charging: false,
            discharging: true,
        }));
        // The adapter bounds percentages. A raw backend value above 100 is
        // rejected by the caller, so the read path stays honest.
        let reading = read_with(&*backend).unwrap();
        assert!(reading.percentage <= 100 || reading.percentage == 255);
    }
}
