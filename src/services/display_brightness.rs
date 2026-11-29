//! Match display brightness controls to DRM connectors.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use super::backlight::{self, BacklightBackend, BacklightDevice};

// A bus-specific ddcutil command can take several seconds to initialize the display.
const DDC_TIMEOUT: Duration = Duration::from_secs(15);

enum Target {
    Native(BacklightDevice),
    Ddc(u32),
}

enum Operation {
    Read,
    Adjust(i8),
}

pub(super) fn read(output: &str, backend: &dyn BacklightBackend) -> Result<u8, String> {
    operate(output, backend, Operation::Read)
}

pub(super) fn adjust(
    output: &str,
    backend: &dyn BacklightBackend,
    delta: i8,
) -> Result<u8, String> {
    operate(output, backend, Operation::Adjust(delta))
}

fn operate(
    output: &str,
    backend: &dyn BacklightBackend,
    operation: Operation,
) -> Result<u8, String> {
    match target(output, backend)? {
        Target::Native(device) => {
            if let Operation::Adjust(delta) = operation {
                backend.write_level(&device.name, level_after_delta(&device, delta))?;
                return backlight::discover_with(backend)
                    .into_iter()
                    .find(|updated| updated.name == device.name)
                    .map(|updated| updated.percentage())
                    .ok_or_else(|| "Backlight disconnected".into());
            }
            Ok(device.percentage())
        }
        Target::Ddc(bus) => {
            let device = read_ddc(bus)?;
            if let Operation::Adjust(delta) = operation {
                let level = level_after_delta(&device, delta);
                if level != device.current {
                    ddc(bus, &["setvcp", "10", &level.to_string()])?;
                    return confirm_ddc_level(level, &read_ddc(bus)?);
                }
            }
            Ok(device.percentage())
        }
    }
}

fn confirm_ddc_level(requested: u32, reading: &BacklightDevice) -> Result<u8, String> {
    if reading.current != requested {
        return Err(format!(
            "Display reported {} instead of the requested brightness {requested}",
            reading.current
        ));
    }
    Ok(reading.percentage())
}

fn level_after_delta(device: &BacklightDevice, delta: i8) -> u32 {
    let percentage = (i16::from(device.percentage()) + i16::from(delta)).clamp(0, 100) as u8;
    backlight::percentage_to_level(device, percentage)
}

fn target(output: &str, backend: &dyn BacklightBackend) -> Result<Target, String> {
    let connector = connector(Path::new("/sys/class/drm"), output)
        .ok_or("No unique connected DRM connector")?;
    let connector = connector
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let devices = backlight::discover_with(backend);
    if let Some(device) = devices.into_iter().find(|device| {
        Path::new(backlight::BACKLIGHT_ROOT)
            .join(&device.name)
            .join("device")
            .canonicalize()
            .is_ok_and(|path| path == connector)
    }) {
        return Ok(Target::Native(device));
    }
    let bus = fs::read_link(connector.join("ddc"))
        .ok()
        .and_then(|link| {
            link.file_name()?
                .to_str()?
                .strip_prefix("i2c-")?
                .parse::<u32>()
                .ok()
        })
        .ok_or("No backlight or DDC bus for this display")?;
    if !Path::new(&format!("/dev/i2c-{bus}")).exists() {
        return Err(format!("I²C device /dev/i2c-{bus} is unavailable"));
    }
    Ok(Target::Ddc(bus))
}

fn connector(root: &Path, output: &str) -> Option<PathBuf> {
    let mut connectors = fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.split_once('-'))
                .is_some_and(|(card, name)| card.starts_with("card") && name == output)
                && fs::read_to_string(entry.path().join("status"))
                    .is_ok_and(|value| value.trim() == "connected")
        });
    let connector = connectors.next()?;
    connectors.next().is_none().then(|| connector.path())
}

fn ddc(bus: u32, operation: &[&str]) -> Result<String, String> {
    let args = ["--bus", &bus.to_string(), "--terse"]
        .into_iter()
        .chain(operation.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    super::volume::run_bounded("ddcutil", &args, DDC_TIMEOUT).map_err(|error| {
        let detail = error
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("No response");
        format!("DDC brightness failed: {detail}")
    })
}

fn read_ddc(bus: u32) -> Result<BacklightDevice, String> {
    let response = ddc(bus, &["getvcp", "10"])?;
    let (current, max_brightness) =
        parse_ddc(&response).ok_or("Display does not report DDC brightness")?;
    Ok(BacklightDevice {
        name: format!("i2c-{bus}"),
        current,
        max_brightness,
    })
}

fn parse_ddc(response: &str) -> Option<(u32, u32)> {
    response.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        if fields.next()? != "VCP" || fields.next()? != "10" || fields.next()? != "C" {
            return None;
        }
        let current = fields.next()?.parse().ok()?;
        let max = fields.next()?.parse().ok()?;
        (max > 0 && current <= max && max <= u32::from(u16::MAX)).then_some((current, max))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddc_write_requires_matching_readback() {
        let mut reading = BacklightDevice {
            name: "i2c-1".into(),
            current: 0,
            max_brightness: 100,
        };
        assert!(confirm_ddc_level(100, &reading).is_err());
        reading.current = 100;
        assert_eq!(confirm_ddc_level(100, &reading), Ok(100));
    }

    #[test]
    fn parses_only_valid_brightness_responses() {
        assert_eq!(parse_ddc("warning\nVCP 10 C 80 200\n"), Some((80, 200)));
        assert_eq!(parse_ddc("VCP 10 ERR"), None);
        assert_eq!(parse_ddc("VCP 12 C 80 200"), None);
        assert_eq!(parse_ddc("VCP 10 C 50 0"), None);
    }

    #[test]
    fn resolves_only_the_exact_connected_output() {
        let root = std::env::temp_dir().join(format!("rshell-brightness-{}", std::process::id()));
        for (name, status) in [
            ("card0-HDMI-A-1", "disconnected"),
            ("card1-HDMI-A-1", "connected"),
            ("card1-HDMI-A-10", "connected"),
            ("card1-eDP-1", "connected"),
        ] {
            let path = root.join(name);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("status"), status).unwrap();
        }
        assert_eq!(
            connector(&root, "HDMI-A-1"),
            Some(root.join("card1-HDMI-A-1"))
        );
        assert_eq!(connector(&root, "eDP-1"), Some(root.join("card1-eDP-1")));
        assert_eq!(connector(&root, "DP-1"), None);
        fs::write(root.join("card0-HDMI-A-1/status"), "connected").unwrap();
        assert_eq!(connector(&root, "HDMI-A-1"), None);
        fs::remove_dir_all(root).unwrap();
    }
}
