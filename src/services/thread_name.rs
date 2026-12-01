//! The name of every thread the shell starts.
//!
//! Linux keeps the first 15 bytes of a thread name. `top -H`, `ps -L`, and a
//! debugger show two threads alike when their names agree that far, so every
//! name here differs from the others within those bytes.

/// Defines the names, and lists them for the uniqueness test.
macro_rules! thread_names {
    ($($name:ident = $value:literal;)+) => {
        $(pub const $name: &str = $value;)+

        #[cfg(test)]
        const ALL: &[&str] = &[$($name),+];
    };
}

thread_names! {
    BACKLIGHT = "rshell-backlight";
    BATTERY = "rshell-battery";
    CAPTURE = "rshell-capture";
    CHILD_STDERR = "rshell-child-err";
    CHILD_STDOUT = "rshell-child-out";
    CLIPBOARD = "rshell-clipboard";
    COMMAND_SOCKET = "rshell-command-socket";
    DEFAULT_APPS = "rshell-default-apps";
    FILE_CHOOSER = "rshell-file-chooser";
    HYPRLAND_COMMANDS = "rshell-hypr-commands";
    HYPRLAND_EVENTS = "rshell-hypr-events";
    HYPRLAND_SURFACES = "rshell-hypr-surfaces";
    LAUNCHER = "rshell-launcher";
    MEDIA = "rshell-media";
    NETWORK = "rshell-network";
    NIGHT_LIGHT = "rshell-night-light";
    NOTIFICATIONS = "rshell-notifications";
    POPUP_BACKDROP = "rshell-popup-backdrop";
    POPUP_BLUR = "rshell-popup-blur";
    SENSORS = "rshell-sensors";
    SHELL_CONFIG = "rshell-shell-config";
    TRAY = "rshell-tray";
    VOLUME = "rshell-volume";
    WALLPAPER = "rshell-wallpaper";
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;

    /// The bytes of a thread name that Linux keeps: `TASK_COMM_LEN` without
    /// its NUL.
    const KEPT_BYTES: usize = 15;

    #[test]
    fn test_services_thread_name_all_names_differ_within_the_bytes_linux_keeps() -> Result<()> {
        // -- Exec
        let mut shown: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for name in ALL {
            assert!(
                name.is_ascii() && name.starts_with("rshell-"),
                "Should name the thread rshell-<purpose>: {name}"
            );
            let kept = &name[..name.len().min(KEPT_BYTES)];
            shown.entry(kept).or_default().push(name);
        }

        // -- Check
        let alike: Vec<_> = shown.values().filter(|names| names.len() > 1).collect();
        assert!(
            alike.is_empty(),
            "Should differ within {KEPT_BYTES} bytes: {alike:?}"
        );

        Ok(())
    }

    #[test]
    fn test_services_thread_name_literal_names_finds_none_in_the_source() -> Result<()> {
        // -- Exec
        let literals = literal_names(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))?;

        // -- Check
        // A name written where the thread starts is not checked with the
        // others.
        assert!(
            literals.is_empty(),
            "Should take each thread name from the table: {literals:?}"
        );

        Ok(())
    }

    #[test]
    fn test_services_thread_name_literal_names_finds_builder_names_only() -> Result<()> {
        // -- Setup & Fixtures
        // NAME stands for `.name`, so the scan of this file finds no literal
        // here.
        let source = r#"
            std::thread::Builder::new()NAME("rshell-one".into()).spawn(run)?;
            thread::Builder::new()
                NAME("rshell-two".to_owned())
                .spawn(run)?;
            Builder::session()?NAME("org.example.Service")?;
            let namespace = "rshell-popup";
            thread::Builder::new()NAME(thread_name::TRAY.into());
        "#
        .replace("NAME", ".name");

        // -- Exec
        let mut names = Vec::new();
        push_literal_names(&source, &mut names);

        // -- Check
        assert_eq!(names, ["rshell-one", "rshell-two"]);

        Ok(())
    }

    // -- Test Support

    /// The thread names written as string literals in the Rust files under
    /// `dir`, which belong in the table instead.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    fn literal_names(dir: &Path) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                names.extend(literal_names(&path)?);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                push_literal_names(&std::fs::read_to_string(&path)?, &mut names);
            }
        }
        Ok(names)
    }

    /// Push each `rshell-` string literal that `source` passes to `.name(`.
    /// A bus name passed to a zbus builder has another prefix.
    fn push_literal_names(source: &str, names: &mut Vec<String>) {
        names.extend(
            source
                .split(".name(\"")
                .skip(1)
                .filter_map(|rest| rest.split('"').next())
                .filter(|name| name.starts_with("rshell-"))
                .map(str::to_owned),
        );
    }
}

// endregion: --- Tests
