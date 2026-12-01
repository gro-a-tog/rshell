//! Shell settings for the appearance and shell pages.
//!
//! The settings hold the appearance preferences and the bar layout choices.
//! Every update is validated before it is accepted, and the accepted settings
//! are persisted off the UI thread.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use crate::theme::{Opacity, Preferences};

/// The largest `min_corner_radius` in px: the container radius.
pub const MAX_MIN_CORNER_RADIUS: u8 = 14;

/// The clock format shown in the bar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClockFormat {
    #[default]
    TwentyFourHour,
    TwelveHour,
}

/// The date shown next to the clock.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DateDisplay {
    #[default]
    Short,
    Long,
    Hidden,
}

/// A tuning setting: `"auto"` follows the token, and a number sets the value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "KnobValue", into = "KnobValue")]
pub enum Knob {
    #[default]
    Auto,
    Set(u8),
}

/// How a [`Knob`] is written in `shell.json`: `"auto"` or a whole number.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum KnobValue {
    Word(String),
    Number(u8),
}

/// Appearance preferences that the user can change.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppearanceSettings {
    /// Replace translucent glass with solid tints.
    pub reduced_transparency: bool,

    /// Use solid surfaces with strong edges.
    pub high_contrast: bool,

    /// Keep the tint but ask the compositor for no blur.
    pub power_saver: bool,

    /// Suppress non-essential motion.
    pub reduced_motion: bool,
    pub wallpaper_accent: bool,

    /// The least glass tint opacity in percent. Text contrast may raise it.
    pub glass_opacity: Knob,

    /// The least frost tint opacity in percent. Text contrast may raise it.
    pub frost_opacity: Knob,

    /// The least radius of a corner inside a panel, in px.
    pub min_corner_radius: Knob,
}

// region:    --- Knob

impl Knob {
    /// The set value, or `None` for `"auto"`.
    pub fn value(self) -> Option<u8> {
        match self {
            Self::Auto => None,
            Self::Set(value) => Some(value),
        }
    }

    /// Check that a set value is at most `max`. `key` names the setting.
    fn validate(self, key: &str, max: u8) -> crate::Result<()> {
        match self {
            Self::Set(value) if value > max => Err(format!(
                "{key} must be \"auto\" or a number from 0 to {max}, got {value}"
            )
            .into()),
            _ => Ok(()),
        }
    }
}

impl TryFrom<KnobValue> for Knob {
    type Error = crate::Error;

    fn try_from(value: KnobValue) -> crate::Result<Self> {
        match value {
            KnobValue::Number(number) => Ok(Self::Set(number)),
            KnobValue::Word(word) if word == "auto" => Ok(Self::Auto),
            KnobValue::Word(word) => {
                Err(format!("expected \"auto\" or a whole number, got \"{word}\"").into())
            }
        }
    }
}

impl From<Knob> for KnobValue {
    fn from(knob: Knob) -> Self {
        match knob {
            Knob::Auto => Self::Word("auto".to_owned()),
            Knob::Set(number) => Self::Number(number),
        }
    }
}

// endregion: --- Knob

// region:    --- AppearanceSettings

impl AppearanceSettings {
    /// Build the appearance settings from the theme preferences.
    #[cfg(test)]
    pub fn from_preferences(preferences: &Preferences) -> Self {
        let knob = |value: Option<u8>| value.map_or(Knob::Auto, Knob::Set);
        Self {
            reduced_transparency: preferences.reduced_transparency,
            high_contrast: preferences.high_contrast,
            power_saver: preferences.power_saver,
            reduced_motion: preferences.reduced_motion,
            wallpaper_accent: false,
            glass_opacity: knob(preferences.glass_opacity.map(u8::from)),
            frost_opacity: knob(preferences.frost_opacity.map(u8::from)),
            min_corner_radius: knob(preferences.min_corner_radius),
        }
    }

    /// Build the theme preferences from the appearance settings.
    pub fn to_preferences(self) -> Preferences {
        Preferences {
            reduced_transparency: self.reduced_transparency,
            high_contrast: self.high_contrast,
            power_saver: self.power_saver,
            reduced_motion: self.reduced_motion,
            glass_opacity: self.glass_opacity.value().map(Opacity::from_percent),
            frost_opacity: self.frost_opacity.value().map(Opacity::from_percent),
            min_corner_radius: self.min_corner_radius.value(),
        }
    }

    /// Validate the tuning settings.
    pub fn validate(&self) -> crate::Result<()> {
        self.glass_opacity.validate("glass opacity", 100)?;
        self.frost_opacity.validate("frost opacity", 100)?;
        self.min_corner_radius
            .validate("smallest corner radius", MAX_MIN_CORNER_RADIUS)
    }
}

// endregion: --- AppearanceSettings

/// The bar layout and output placement choices.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShellSettings {
    pub clock_format: ClockFormat,
    pub date_display: DateDisplay,

    /// The preferred output for the bar. Empty means automatic placement.
    pub bar_output: Option<String>,

    /// The number of dock applications that the bar shows.
    pub dock_max_items: u32,
    pub dock_pins: Vec<String>,
    pub show_keyboard_layout: bool,
    pub show_volume: bool,
    pub show_brightness: bool,
    pub show_battery: bool,
    pub always_show_battery_on_bar: bool,
    pub show_media: bool,
    pub show_tray: bool,
    pub show_dock: bool,
    pub show_launcher: bool,

    /// Keep a bounded clipboard history in memory and show its shell entry point.
    pub clipboard_history: bool,
    pub show_weather: bool,
    pub show_lock_keys: bool,
    pub dock_edge_reveal: bool,

    // Accept settings written by older versions.
    #[serde(rename = "night_light_schedule", skip_serializing)]
    _night_light_schedule: bool,
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            clock_format: ClockFormat::default(),
            date_display: DateDisplay::default(),
            bar_output: None,
            dock_max_items: 8,
            dock_pins: Vec::new(),
            show_keyboard_layout: true,
            show_volume: true,
            show_brightness: true,
            show_battery: true,
            always_show_battery_on_bar: false,
            show_media: true,
            show_tray: true,
            show_dock: true,
            show_launcher: false,
            clipboard_history: false,
            show_weather: false,
            show_lock_keys: true,
            dock_edge_reveal: false,
            _night_light_schedule: false,
        }
    }
}

impl ShellSettings {
    /// Validate the shell settings.
    pub fn validate(&self) -> crate::Result<()> {
        if let Some(output) = &self.bar_output
            && output.trim().is_empty()
        {
            return Err("bar output must not be empty".into());
        }
        if self.dock_max_items == 0 || self.dock_max_items > 20 {
            return Err(format!(
                "dock item limit must be between 1 and 20, got {}",
                self.dock_max_items
            )
            .into());
        }
        if self.dock_pins.len() > 20 {
            return Err("the dock can store at most 20 favorites".into());
        }
        let mut unique = std::collections::BTreeSet::new();
        if self
            .dock_pins
            .iter()
            .any(|id| id.trim().is_empty() || id.len() > 255 || !unique.insert(id))
        {
            return Err("dock favorites must be unique desktop entry IDs".into());
        }
        Ok(())
    }
}

/// The complete shell configuration.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShellConfig {
    pub appearance: AppearanceSettings,
    pub shell: ShellSettings,
}

impl ShellConfig {
    /// Validate every section of the configuration.
    pub fn validate(&self) -> crate::Result<()> {
        self.appearance.validate()?;
        self.shell.validate()
    }
}

/// Resolve the path of the shell configuration file.
pub fn config_path() -> PathBuf {
    crate::services::wallpaper::config_dir().join("shell.json")
}

/// Load the configuration from a path. A missing file gives the defaults.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
pub fn load_from_path(path: &Path) -> crate::Result<ShellConfig> {
    if !path.exists() {
        return Ok(ShellConfig::default());
    }
    let content = fs::read_to_string(path)?;
    let config: ShellConfig = serde_json::from_str(&content)
        .map_err(|error| format!("invalid shell configuration: {error}"))?;
    config.validate()?;
    Ok(config)
}

/// Save the configuration to a path with an atomic write.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
pub fn save_to_path(config: &ShellConfig, path: &Path) -> crate::Result<()> {
    config.validate()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let content = serde_json::to_string_pretty(config)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, content)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Load the configuration from the XDG config directory.
pub fn load() -> ShellConfig {
    load_from_path(&config_path()).unwrap_or_default()
}

/// Result of one configuration apply.
#[derive(Clone, Debug)]
pub enum ConfigResult {
    /// The configuration was validated, saved, and accepted.
    Accepted(ShellConfig),

    /// The configuration was rejected.
    Rejected(crate::Failure),
}

/// Runtime that persists configuration updates off the UI thread.
///
/// An update is accepted only after it is validated and saved. A failed save
/// keeps the last accepted configuration.
pub struct ShellConfigRuntime {
    accepted: ShellConfig,
    generation: u64,
    pending: Option<(u64, ShellConfig)>,
    result_rx: Receiver<(u64, ConfigResult)>,
    work_tx: Sender<(u64, ShellConfig)>,
}

impl ShellConfigRuntime {
    /// Build the runtime with the accepted configuration.
    ///
    /// The updates are saved to the XDG config directory. Fails when the OS
    /// refuses the worker thread.
    pub fn new(settings: ShellConfig) -> crate::Result<Self> {
        Self::from_path(settings, config_path())
    }

    /// Build the runtime with an explicit save path. Fixture tests use this.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    pub fn from_path(settings: ShellConfig, path: impl Into<PathBuf>) -> crate::Result<Self> {
        let path = path.into();
        let (work_tx, work_rx) = mpsc::channel::<(u64, ShellConfig)>();
        let (result_tx, result_rx) = mpsc::channel::<(u64, ConfigResult)>();
        std::thread::Builder::new()
            .name(crate::services::thread_name::SHELL_CONFIG.into())
            .spawn(move || {
                while let Ok((generation, config)) = work_rx.recv() {
                    let result = match config.validate() {
                        Err(error) => ConfigResult::Rejected(error.into()),
                        Ok(()) => match save_to_path(&config, &path) {
                            Ok(()) => ConfigResult::Accepted(config),
                            Err(error) => ConfigResult::Rejected(error.into()),
                        },
                    };
                    if result_tx.send((generation, result)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            accepted: settings,
            generation: 0,
            pending: None,
            result_rx,
            work_tx,
        })
    }

    /// The accepted configuration.
    #[cfg(test)]
    pub fn settings(&self) -> &ShellConfig {
        &self.accepted
    }

    /// Include any validated update that is still being saved.
    pub fn desired(&self) -> &ShellConfig {
        self.pending
            .as_ref()
            .map_or(&self.accepted, |(_, config)| config)
    }

    /// Request a new configuration.
    ///
    /// The settings are validated before the request is sent, so an invalid
    /// update never reaches the worker.
    pub fn apply(&mut self, settings: ShellConfig) -> crate::Result<u64> {
        settings.validate()?;
        self.generation += 1;
        let generation = self.generation;
        self.work_tx
            .send((generation, settings.clone()))
            .map_err(|_| "the settings worker is unavailable".to_owned())?;
        self.pending = Some((generation, settings));
        Ok(generation)
    }

    /// Poll for worker results. Only the pending generation is accepted.
    pub fn poll_results(&mut self) -> Option<ConfigResult> {
        let mut latest = None;
        while let Ok((generation, result)) = self.result_rx.try_recv() {
            if self.pending.as_ref().map(|(id, _)| *id) != Some(generation) {
                continue;
            }
            self.pending = None;
            if let ConfigResult::Accepted(config) = &result {
                self.accepted = config.clone();
            }
            latest = Some(result);
        }
        latest
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn test_services_shell_config_validate_default_is_valid() -> Result<()> {
        // -- Setup & Fixtures
        let config = ShellConfig::default();

        // -- Exec & Check
        assert!(config.validate().is_ok());
        assert!(!config.shell.clipboard_history);

        Ok(())
    }

    #[test]
    fn test_services_shell_config_validate_dock_limit() -> Result<()> {
        // -- Setup & Fixtures
        let mut config = ShellConfig::default();

        // -- Exec & Check
        config.shell.dock_max_items = 0;
        assert!(config.validate().is_err());
        config.shell.dock_max_items = 21;
        assert!(config.validate().is_err());
        config.shell.dock_max_items = 20;
        assert!(config.validate().is_ok());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_shell_config_apply_favorites_are_backward_compatible_and_editable_while_saving()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut config: ShellConfig = serde_json::from_str(r#"{"shell":{"show_dock":true}}"#)?;
        assert!(config.shell.dock_pins.is_empty());
        config.shell.dock_pins.push("org.example.Editor".to_owned());

        let path = temp_path("dock-favorites");
        let mut runtime = ShellConfigRuntime::from_path(ShellConfig::default(), path.clone())?;
        let mut invalid = config.clone();
        invalid
            .shell
            .dock_pins
            .push("org.example.Editor".to_owned());

        // -- Exec
        assert!(runtime.apply(invalid).is_err());
        runtime.apply(config)?;
        let mut combined = runtime.desired().clone();
        combined.shell.show_launcher = true;
        runtime.apply(combined.clone())?;

        // -- Check
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while runtime.poll_results().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "favorites save timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(runtime.settings(), &combined);
        let saved: ShellConfig = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        assert_eq!(saved, combined);
        std::fs::remove_file(path)?;

        Ok(())
    }

    #[test]
    fn test_services_shell_config_validate_rejects_empty_bar_output() -> Result<()> {
        // -- Setup & Fixtures
        let mut config = ShellConfig::default();
        config.shell.bar_output = Some("   ".to_owned());

        // -- Exec & Check
        assert!(config.validate().is_err());

        Ok(())
    }

    #[test]
    fn test_services_shell_config_deserialize_without_bar_output_uses_automatic_placement()
    -> Result<()> {
        // -- Exec
        let config: ShellConfig = serde_json::from_str("{}")?;

        // -- Check
        assert_eq!(config.shell.bar_output, None);
        assert!(!config.shell.clipboard_history);
        assert!(config.validate().is_ok());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_shell_config_load_from_path_rejects_unknown_fields() -> Result<()> {
        // -- Setup & Fixtures
        let body = r#"{"appearance":{"reduced_transparency":true,"high_contrast":false,"power_saver":false,"reduced_motion":false},"shell":{"clock_format":"twentyfourhour","date_display":"short","dock_max_items":8,"show_keyboard_layout":true,"show_volume":true,"show_brightness":true,"show_battery":true,"show_media":true,"show_tray":true,"show_dock":true,"show_launcher":true},"extra":1}"#;
        let path = temp_path("unknown");
        std::fs::write(&path, body)?;

        // -- Exec
        let result = load_from_path(&path);

        // -- Check
        assert!(result.is_err());
        let _ = std::fs::remove_file(&path);

        Ok(())
    }

    #[test]
    fn test_services_shell_config_clock_format_deserialize_rejects_unknown_format() -> Result<()> {
        // -- Setup & Fixtures
        let body = r#"{"clock_format":"banana"}"#;

        // -- Exec
        let parsed: serde_json::Result<ClockFormat> = serde_json::from_str(body);

        // -- Check
        assert!(parsed.is_err());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_shell_config_save_to_path_and_load_round_trip() -> Result<()> {
        // -- Setup & Fixtures
        let path = temp_path("round-trip");
        let mut config = ShellConfig::default();
        config.shell.clock_format = ClockFormat::TwelveHour;
        config.shell.date_display = DateDisplay::Long;
        config.shell.bar_output = Some("DP-2".to_owned());
        config.shell.show_dock = false;
        config.shell.clipboard_history = true;
        config.appearance.high_contrast = true;

        // -- Exec
        save_to_path(&config, &path)?;
        let loaded = load_from_path(&path)?;

        // -- Check
        assert_eq!(loaded, config);
        let _ = std::fs::remove_file(&path);

        Ok(())
    }

    #[test]
    fn test_services_shell_config_settings_serde_accepts_and_omits_old_night_light_schedule()
    -> Result<()> {
        // -- Exec
        let settings: ShellSettings =
            serde_json::from_str(r#"{"night_light_schedule":true,"show_weather":true}"#)?;

        // -- Check
        assert!(settings.show_weather);
        assert!(!serde_json::to_string(&settings)?.contains("night_light_schedule"));

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_shell_config_load_from_path_missing_file_gives_defaults() -> Result<()> {
        // -- Setup & Fixtures
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);

        // -- Exec
        let loaded = load_from_path(&path)?;

        // -- Check
        assert_eq!(loaded, ShellConfig::default());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_shell_config_load_from_path_rejects_invalid_saved_config() -> Result<()> {
        // -- Setup & Fixtures
        let path = temp_path("invalid");
        let mut config = ShellConfig::default();
        config.shell.dock_max_items = 0;
        std::fs::write(&path, serde_json::to_string_pretty(&config)?)?;

        // -- Exec & Check
        assert!(load_from_path(&path).is_err());
        let _ = std::fs::remove_file(&path);

        Ok(())
    }

    #[test]
    fn test_services_shell_config_from_preferences_round_trips() -> Result<()> {
        // -- Setup & Fixtures
        let preferences = Preferences {
            reduced_transparency: true,
            high_contrast: false,
            power_saver: true,
            reduced_motion: false,
            glass_opacity: Some(Opacity::from_percent(70)),
            frost_opacity: None,
            min_corner_radius: Some(4),
        };

        // -- Exec
        let appearance = AppearanceSettings::from_preferences(&preferences);

        // -- Check
        assert_eq!(appearance.to_preferences(), preferences);

        Ok(())
    }

    #[test]
    fn test_services_shell_config_apply_rejects_invalid_update() -> Result<()> {
        // -- Setup & Fixtures
        let mut runtime =
            ShellConfigRuntime::from_path(ShellConfig::default(), temp_path("runtime-invalid"))?;
        let mut config = ShellConfig::default();
        config.shell.dock_max_items = 0;

        // -- Exec & Check
        assert!(runtime.apply(config).is_err());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_shell_config_apply_accepts_valid_update() -> Result<()> {
        // -- Setup & Fixtures
        let path = temp_path("runtime-valid");
        let mut runtime = ShellConfigRuntime::from_path(ShellConfig::default(), path.clone())?;
        let mut config = ShellConfig::default();
        config.shell.show_tray = false;

        // -- Exec
        let generation = runtime.apply(config)?;

        // -- Check
        assert_eq!(generation, 1);
        // The save runs on the worker thread, so the result may arrive later.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut accepted = false;
        while std::time::Instant::now() < deadline {
            if let Some(ConfigResult::Accepted(saved)) = runtime.poll_results() {
                assert!(!saved.shell.show_tray);
                accepted = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(accepted, "the runtime did not accept the update");
        assert!(!runtime.settings().shell.show_tray);
        let _ = std::fs::remove_file(&path);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_shell_config_apply_keeps_last_accepted_config_on_failure() -> Result<()> {
        // -- Setup & Fixtures
        let dir = temp_path("runtime-failure");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        // A directory in place of the file makes the save fail.
        let path = dir.join("shell.json");
        std::fs::create_dir_all(&path)?;
        let mut runtime = ShellConfigRuntime::from_path(ShellConfig::default(), path)?;
        let mut config = ShellConfig::default();
        config.shell.show_dock = false;

        // -- Exec
        runtime.apply(config)?;

        // -- Check
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut rejected = false;
        while std::time::Instant::now() < deadline {
            if let Some(ConfigResult::Rejected(_)) = runtime.poll_results() {
                rejected = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(rejected, "the runtime did not report the failure");
        assert!(runtime.settings().shell.show_dock);
        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    fn test_services_shell_config_appearance_knobs_default_to_auto_and_serialize_as_auto()
    -> Result<()> {
        // -- Setup & Fixtures
        let config = ShellConfig::default();

        // -- Exec
        let json: serde_json::Value = serde_json::to_value(&config)?;
        let missing: ShellConfig = serde_json::from_str(r#"{"appearance":{}}"#)?;

        // -- Check
        for key in ["glass_opacity", "frost_opacity", "min_corner_radius"] {
            assert_eq!(json["appearance"][key], "auto", "{key}");
        }
        assert_eq!(missing, config);
        assert_eq!(config.appearance.to_preferences(), Preferences::default());

        Ok(())
    }

    #[test]
    fn test_services_shell_config_appearance_knobs_round_trip_through_json() -> Result<()> {
        // -- Setup & Fixtures
        let body =
            r#"{"appearance":{"glass_opacity":70,"frost_opacity":"auto","min_corner_radius":4}}"#;

        // -- Exec
        let config: ShellConfig = serde_json::from_str(body)?;
        let again: ShellConfig = serde_json::from_str(&serde_json::to_string(&config)?)?;

        // -- Check
        assert_eq!(config.appearance.glass_opacity, Knob::Set(70));
        assert_eq!(config.appearance.frost_opacity, Knob::Auto);
        assert_eq!(config.appearance.min_corner_radius, Knob::Set(4));
        assert_eq!(again, config);
        let preferences = config.appearance.to_preferences();
        assert_eq!(preferences.glass_opacity, Some(Opacity::from_percent(70)));
        assert_eq!(preferences.frost_opacity, None);
        assert_eq!(preferences.min_corner_radius, Some(4));

        Ok(())
    }

    #[test]
    fn test_services_shell_config_appearance_knobs_reject_other_words_and_out_of_range_values()
    -> Result<()> {
        // -- Exec & Check
        for body in [
            r#"{"appearance":{"glass_opacity":"high"}}"#,
            r#"{"appearance":{"frost_opacity":-5}}"#,
            r#"{"appearance":{"min_corner_radius":2.5}}"#,
            r#"{"appearance":{"glass_opacity":300}}"#,
        ] {
            assert!(serde_json::from_str::<ShellConfig>(body).is_err(), "{body}");
        }
        for (field, value) in [("glass", 101), ("frost", 140), ("radius", 15)] {
            let mut config = ShellConfig::default();
            match field {
                "glass" => config.appearance.glass_opacity = Knob::Set(value),
                "frost" => config.appearance.frost_opacity = Knob::Set(value),
                _ => config.appearance.min_corner_radius = Knob::Set(value),
            }
            assert!(config.validate().is_err(), "{field} {value}");
        }
        let mut edge = ShellConfig::default();
        edge.appearance.glass_opacity = Knob::Set(100);
        edge.appearance.min_corner_radius = Knob::Set(MAX_MIN_CORNER_RADIUS);
        edge.validate()?;

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_shell_config_apply_saves_appearance_knobs_and_loads_them_back() -> Result<()> {
        // -- Setup & Fixtures
        let path = temp_path("knobs");
        let mut runtime = ShellConfigRuntime::from_path(ShellConfig::default(), path.clone())?;
        let mut config = ShellConfig::default();
        config.appearance.glass_opacity = Knob::Set(80);
        config.appearance.min_corner_radius = Knob::Set(0);
        let mut invalid = config.clone();
        invalid.appearance.frost_opacity = Knob::Set(101);

        // -- Exec
        assert!(runtime.apply(invalid).is_err());
        runtime.apply(config.clone())?;

        // -- Check
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let saved = loop {
            match runtime.poll_results() {
                Some(ConfigResult::Accepted(saved)) => break saved,
                Some(ConfigResult::Rejected(message)) => return Err(message.into()),
                None if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                None => return Err("the settings worker did not answer".into()),
            }
        };
        assert_eq!(saved, config);
        assert_eq!(load_from_path(&path)?, config);
        let _ = std::fs::remove_file(&path);

        Ok(())
    }

    // -- Test Support

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rshell-shell-config-{}-{}-{name}.json",
            std::process::id(),
            line!()
        ))
    }
}

// endregion: --- Tests
