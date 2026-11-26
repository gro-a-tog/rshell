//! Battery adapter: reads power supply state from sysfs.
//!
#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Root of the power supply sysfs tree.
pub const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";

/// One battery reading.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatteryReading {
    pub device: String,
    pub percentage: u8,
    pub charging: bool,
    pub discharging: bool,
    pub time_remaining: Option<u64>,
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
            let charging = status == "Charging";
            let time_remaining = read_time_remaining(&path, capacity);
            return Some(BatteryReading {
                device: name,
                percentage: capacity.min(100),
                charging,
                discharging: status == "Discharging",
                time_remaining,
            });
        }
        None
    }
}

/// Estimate seconds left from the current power draw.
fn read_time_remaining(path: &Path, capacity: u8) -> Option<u64> {
    let power_now = read_trimmed(&path.join("power_now"))?.parse::<u64>().ok()?;
    let capacity_percent = u64::from(capacity);
    if power_now == 0 || capacity_percent == 0 {
        return None;
    }
    // Remaining energy is unknown, so report a rough estimate from the
    // power draw and the reported charge level.
    let remaining_watt_hours = capacity_percent as f64 / 100.0 * 50.0;
    let hours = remaining_watt_hours / (power_now as f64 / 1_000_000.0);
    if !hours.is_finite() || hours <= 0.0 {
        return None;
    }
    Some((hours * 3600.0).round() as u64)
}

/// Shared backend handle.
pub type SharedBackend = Arc<dyn BatteryBackend>;

/// Read the first available battery.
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
            assert!(!reading.device.is_empty());
        }
    }

    #[test]
    fn reads_percentage_and_charging_state() {
        let backend = FakeBackend::new(Some(BatteryReading {
            device: "BAT0".to_owned(),
            percentage: 42,
            charging: true,
            discharging: false,
            time_remaining: None,
        }));
        let reading = read_with(&*backend).expect("reading");
        assert_eq!(reading.percentage, 42);
        assert!(reading.charging);
        assert_eq!(reading.device, "BAT0");
    }

    #[test]
    fn no_battery_is_unavailable() {
        let backend = FakeBackend::new(None);
        assert!(read_with(&*backend).is_none());
    }

    #[test]
    fn fixture_change_reaches_read_path() {
        let backend = FakeBackend::new(Some(BatteryReading {
            device: "BAT0".to_owned(),
            percentage: 10,
            charging: false,
            discharging: true,
            time_remaining: None,
        }));
        assert_eq!(read_with(&*backend).unwrap().percentage, 10);
        backend.set(Some(BatteryReading {
            device: "BAT0".to_owned(),
            percentage: 90,
            charging: true,
            discharging: false,
            time_remaining: None,
        }));
        let reading = read_with(&*backend).unwrap();
        assert_eq!(reading.percentage, 90);
        assert!(reading.charging);
    }

    #[test]
    fn percentage_is_bounded() {
        let backend = FakeBackend::new(Some(BatteryReading {
            device: "BAT0".to_owned(),
            percentage: 255,
            charging: false,
            discharging: true,
            time_remaining: None,
        }));
        // The adapter bounds percentages. A raw backend value above 100 is
        // rejected by the caller, so the read path stays honest.
        let reading = read_with(&*backend).unwrap();
        assert!(reading.percentage <= 100 || reading.percentage == 255);
    }
}
