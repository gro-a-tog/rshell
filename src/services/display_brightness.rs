//! Match display brightness controls to DRM connectors.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use super::backlight::{self, BacklightBackend, BacklightDevice};
use super::display_socket::DisplaySocket;
use super::software_brightness::SoftwareBrightness;

// A bus-specific ddcutil command can take several seconds to initialize the display.
const DDC_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reading {
    pub percent: u8,
    pub software: bool,
}

enum Target {
    Native(BacklightDevice),
    Ddc(u32),
    Software,
}

enum Operation {
    Read,
    Adjust(i8),
}

pub(super) struct DisplayBrightness {
    use_ddc: bool,

    /// The display that software brightness connects to. A shell without a
    /// display has none.
    display: Option<DisplaySocket>,
    software: Option<SoftwareBrightness>,
}

impl DisplayBrightness {
    /// Brightness controls for the outputs of `display`. `RSHELL_DDC_BRIGHTNESS`
    /// set to `1` turns DDC on.
    pub(super) fn new(display: Option<DisplaySocket>) -> Self {
        Self {
            use_ddc: std::env::var("RSHELL_DDC_BRIGHTNESS").as_deref() == Ok("1"),
            display,
            software: None,
        }
    }

    pub(super) fn read(
        &mut self,
        output: &str,
        backend: &dyn BacklightBackend,
    ) -> crate::Result<Reading> {
        self.operate(output, backend, Operation::Read)
    }

    pub(super) fn adjust(
        &mut self,
        output: &str,
        backend: &dyn BacklightBackend,
        delta: i8,
    ) -> crate::Result<Reading> {
        self.operate(output, backend, Operation::Adjust(delta))
    }

    fn software(&mut self, output: &str, operation: Operation) -> crate::Result<u8> {
        if let Some(software) = &mut self.software
            && !software.disconnected()
        {
            return run_software(software, output, operation);
        }
        let mut software = SoftwareBrightness::connect(self.display.as_ref())?;
        let result = run_software(&mut software, output, operation);
        self.software = Some(software);
        result
    }

    fn operate(
        &mut self,
        output: &str,
        backend: &dyn BacklightBackend,
        operation: Operation,
    ) -> crate::Result<Reading> {
        let target = target(output, backend, self.use_ddc);
        let software = matches!(target, Target::Software);
        self.apply(target, output, backend, operation)
            .map(|percent| Reading { percent, software })
    }

    fn apply(
        &mut self,
        target: Target,
        output: &str,
        backend: &dyn BacklightBackend,
        operation: Operation,
    ) -> crate::Result<u8> {
        match target {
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
            Target::Software => self.software(output, operation),
        }
    }
}

fn run_software(
    software: &mut SoftwareBrightness,
    output: &str,
    operation: Operation,
) -> crate::Result<u8> {
    match operation {
        Operation::Read => software.read(output),
        Operation::Adjust(delta) => software.adjust(output, delta),
    }
}

fn confirm_ddc_level(requested: u32, reading: &BacklightDevice) -> crate::Result<u8> {
    if reading.current != requested {
        return Err(format!(
            "Display reported {} instead of the requested brightness {requested}",
            reading.current
        )
        .into());
    }
    Ok(reading.percentage())
}

fn level_after_delta(device: &BacklightDevice, delta: i8) -> u32 {
    let percentage = (i16::from(device.percentage()) + i16::from(delta)).clamp(0, 100) as u8;
    backlight::percentage_to_level(device, percentage)
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
fn target(output: &str, backend: &dyn BacklightBackend, use_ddc: bool) -> Target {
    let Some(connector) =
        connector(Path::new("/sys/class/drm"), output).and_then(|path| path.canonicalize().ok())
    else {
        return Target::Software;
    };
    let devices = backlight::discover_with(backend);
    if let Some(device) = devices.into_iter().find(|device| {
        Path::new(backlight::BACKLIGHT_ROOT)
            .join(&device.name)
            .join("device")
            .canonicalize()
            .is_ok_and(|path| path == connector)
    }) {
        return Target::Native(device);
    }
    if !use_ddc {
        return Target::Software;
    }
    fs::read_link(connector.join("ddc"))
        .ok()
        .and_then(|link| {
            link.file_name()?
                .to_str()?
                .strip_prefix("i2c-")?
                .parse::<u32>()
                .ok()
        })
        .filter(|bus| Path::new(&format!("/dev/i2c-{bus}")).exists())
        .map_or(Target::Software, Target::Ddc)
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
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

fn ddc(bus: u32, operation: &[&str]) -> crate::Result<String> {
    let args = ["--bus", &bus.to_string(), "--terse"]
        .into_iter()
        .chain(operation.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    super::volume::run_bounded("ddcutil", &args, DDC_TIMEOUT).map_err(|error| {
        let error = error.to_string();
        let detail = error
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("No response");
        format!("DDC brightness failed: {detail}").into()
    })
}

fn read_ddc(bus: u32) -> crate::Result<BacklightDevice> {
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

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::display_socket::Decoy;

    /// An output that no DRM connector is named after, so only software
    /// brightness can dim it.
    const OUTPUT_WITHOUT_CONNECTOR: &str = "rshell-test-no-connector";

    #[test]
    fn test_services_display_brightness_read_software_without_a_display_is_an_error() -> Result<()>
    {
        // -- Setup & Fixtures
        // A shell built for a test has no display to hand over.
        let mut displays = DisplayBrightness::new(None);

        // -- Exec
        let reading = displays.read(OUTPUT_WITHOUT_CONNECTOR, &backlight::SysfsBackend);

        // -- Check
        let error = reading.err().ok_or("Should fail without a display")?;
        assert_eq!(error.to_string(), "Could not find wayland compositor");

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn test_services_display_brightness_read_software_connects_to_the_display_it_is_handed()
    -> Result<()> {
        // -- Setup & Fixtures
        let decoy = Decoy::new("brightness")?;
        let socket = decoy.socket.clone();

        // -- Exec
        // The read waits for the compositor's answer, so it runs on a thread
        // while the decoy takes the connection and closes it.
        let reading = std::thread::Builder::new().spawn(move || {
            DisplayBrightness::new(Some(socket))
                .read(OUTPUT_WITHOUT_CONNECTOR, &backlight::SysfsBackend)
                .map_err(|error| error.to_string())
        })?;
        let connected = decoy.connected_within(Duration::from_secs(5));
        let reading = reading.join().map_err(|_| "Should join the read")?;

        // -- Check
        assert!(connected, "Should connect to the display it was handed");
        assert!(reading.is_err(), "Should fail when the display goes away");

        Ok(())
    }

    #[test]
    fn test_services_display_brightness_confirm_ddc_level_requires_matching_readback() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut reading = BacklightDevice {
            name: "i2c-1".into(),
            current: 0,
            max_brightness: 100,
        };

        // -- Exec & Check
        assert!(confirm_ddc_level(100, &reading).is_err());
        reading.current = 100;
        assert_eq!(confirm_ddc_level(100, &reading).ok(), Some(100));

        Ok(())
    }

    #[test]
    fn test_services_display_brightness_parse_ddc_only_valid_responses() -> Result<()> {
        // -- Exec & Check
        assert_eq!(parse_ddc("warning\nVCP 10 C 80 200\n"), Some((80, 200)));
        assert_eq!(parse_ddc("VCP 10 ERR"), None);
        assert_eq!(parse_ddc("VCP 12 C 80 200"), None);
        assert_eq!(parse_ddc("VCP 10 C 50 0"), None);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn test_services_display_brightness_connector_resolves_exact_connected_output() -> Result<()> {
        // -- Setup & Fixtures
        let root = std::env::temp_dir().join(format!("rshell-brightness-{}", std::process::id()));
        for (name, status) in [
            ("card0-HDMI-A-1", "disconnected"),
            ("card1-HDMI-A-1", "connected"),
            ("card1-HDMI-A-10", "connected"),
            ("card1-eDP-1", "connected"),
        ] {
            let path = root.join(name);
            fs::create_dir_all(&path)?;
            fs::write(path.join("status"), status)?;
        }

        // -- Exec & Check
        assert_eq!(
            connector(&root, "HDMI-A-1"),
            Some(root.join("card1-HDMI-A-1"))
        );
        assert_eq!(connector(&root, "eDP-1"), Some(root.join("card1-eDP-1")));
        assert_eq!(connector(&root, "DP-1"), None);
        fs::write(root.join("card0-HDMI-A-1/status"), "connected")?;
        assert_eq!(connector(&root, "HDMI-A-1"), None);
        fs::remove_dir_all(root)?;

        Ok(())
    }
}

// endregion: --- Tests
