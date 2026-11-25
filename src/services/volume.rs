//! Volume adapter: reads default sink volume via wpctl.
//!
#![allow(dead_code)]

use std::process::Command;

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

/// Read default sink volume using wpctl.
pub fn read_default() -> Result<VolumeReading, String> {
    let output = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).to_string());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    // Format: "Volume: 0.50" or "Volume: 0.50 [MUTED]"
    let text = text.trim();
    let muted = text.contains("[MUTED]");
    let vol_str = text.split_whitespace().nth(1).ok_or("no volume value")?;
    let volume: f64 = vol_str.parse().map_err(|_| "bad volume".to_string())?;
    Ok(VolumeReading { volume, muted })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn read_default_handles_missing_wpctl() {
        // On systems without wpctl, returns error; no panic
        let _ = read_default();
    }
}
