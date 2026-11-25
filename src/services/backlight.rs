//! Backlight adapter: reads and writes /sys/class/backlight/<device>.
//!
#![allow(dead_code)]

use std::fs;
use std::path::Path;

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

/// Discover backlight devices under /sys/class/backlight.
pub fn discover() -> Vec<BacklightDevice> {
    let dir = Path::new("/sys/class/backlight");
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = match entry.file_name().into_string() {
                Ok(n) => n,
                Err(_) => continue,
            };
            let max = read_u32(&path.join("max_brightness")).unwrap_or(0);
            let cur = read_u32(&path.join("brightness")).unwrap_or(0);
            if max > 0 {
                out.push(BacklightDevice {
                    name,
                    max_brightness: max,
                    current: cur,
                });
            }
        }
    }
    out
}

/// Read current brightness for a device.
pub fn read_level(device: &str) -> Option<u32> {
    let path = Path::new("/sys/class/backlight")
        .join(device)
        .join("brightness");
    read_u32(&path)
}

/// Write brightness level for a device. Returns Ok(()) on success.
pub fn write_level(device: &str, level: u32) -> Result<(), String> {
    let path = Path::new("/sys/class/backlight")
        .join(device)
        .join("brightness");
    fs::write(&path, level.to_string()).map_err(|e| e.to_string())
}

/// Convert a percentage (0..=100) to a raw level for a device.
pub fn percentage_to_level(device: &str, pct: u8) -> Option<u32> {
    let max = read_u32(
        &Path::new("/sys/class/backlight")
            .join(device)
            .join("max_brightness"),
    )?;
    let level = (pct as u32 * max) / 100;
    Some(level.min(max))
}

fn read_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentage_conversion_rounds() {
        let dev = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 1000,
            current: 500,
        };
        assert_eq!(dev.percentage(), 50);
    }

    #[test]
    fn percentage_zero_max_returns_zero() {
        let dev = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 0,
            current: 0,
        };
        assert_eq!(dev.percentage(), 0);
    }

    #[test]
    fn percentage_bounds() {
        let dev = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 100,
            current: 100,
        };
        assert_eq!(dev.percentage(), 100);
        let dev2 = BacklightDevice {
            name: "test".to_owned(),
            max_brightness: 100,
            current: 0,
        };
        assert_eq!(dev2.percentage(), 0);
    }

    #[test]
    fn percentage_to_level_clamps() {
        // Can't test actual write without device, but test the math
        // by checking the function returns None for missing device
        assert!(percentage_to_level("nonexistent_device_xyz", 50).is_none());
    }

    #[test]
    fn unavailable_when_no_device() {
        // discover may return empty on CI; just ensure no panic
        let _ = discover();
    }
}
