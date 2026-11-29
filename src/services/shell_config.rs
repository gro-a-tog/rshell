//! Shell settings for the appearance and shell pages.
//!
//! The settings hold the appearance preferences and the bar layout choices.
//! Every update is validated before it is accepted, and the accepted settings
//! are persisted off the UI thread.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use crate::theme::Preferences;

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
}

impl AppearanceSettings {
    /// Build the appearance settings from the theme preferences.
    pub fn from_preferences(preferences: &Preferences) -> Self {
        Self {
            reduced_transparency: preferences.reduced_transparency,
            high_contrast: preferences.high_contrast,
            power_saver: preferences.power_saver,
            reduced_motion: preferences.reduced_motion,
            wallpaper_accent: false,
        }
    }

    /// Build the theme preferences from the appearance settings.
    pub fn to_preferences(self) -> Preferences {
        Preferences {
            reduced_transparency: self.reduced_transparency,
            high_contrast: self.high_contrast,
            power_saver: self.power_saver,
            reduced_motion: self.reduced_motion,
        }
    }
}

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
    pub fn validate(&self) -> Result<(), String> {
        if let Some(output) = &self.bar_output
            && output.trim().is_empty()
        {
            return Err("bar output must not be empty".to_owned());
        }
        if self.dock_max_items == 0 || self.dock_max_items > 20 {
            return Err(format!(
                "dock item limit must be between 1 and 20, got {}",
                self.dock_max_items
            ));
        }
        if self.dock_pins.len() > 20 {
            return Err("the dock can store at most 20 favorites".to_owned());
        }
        let mut unique = std::collections::BTreeSet::new();
        if self
            .dock_pins
            .iter()
            .any(|id| id.trim().is_empty() || id.len() > 255 || !unique.insert(id))
        {
            return Err("dock favorites must be unique desktop entry IDs".to_owned());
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
    pub fn validate(&self) -> Result<(), String> {
        self.shell.validate()
    }
}

/// Resolve the path of the shell configuration file.
pub fn config_path() -> PathBuf {
    crate::services::wallpaper::config_dir().join("shell.json")
}

/// Load the configuration from a path. A missing file gives the defaults.
pub fn load_from_path(path: &Path) -> Result<ShellConfig, String> {
    if !path.exists() {
        return Ok(ShellConfig::default());
    }
    let content = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let config: ShellConfig = serde_json::from_str(&content)
        .map_err(|error| format!("invalid shell configuration: {error}"))?;
    config.validate()?;
    Ok(config)
}

/// Save the configuration to a path with an atomic write.
pub fn save_to_path(config: &ShellConfig, path: &Path) -> Result<(), String> {
    config.validate()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let content = serde_json::to_string_pretty(config).map_err(|error| error.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, content).map_err(|error| error.to_string())?;
    fs::rename(&tmp, path).map_err(|error| error.to_string())?;
    Ok(())
}

/// Load the configuration from the XDG config directory.
pub fn load() -> ShellConfig {
    load_from_path(&config_path()).unwrap_or_default()
}

/// Save the configuration to the XDG config directory.
pub fn save(config: &ShellConfig) -> Result<(), String> {
    save_to_path(config, &config_path())
}

/// Result of one configuration apply.
#[derive(Clone, Debug)]
pub enum ConfigResult {
    /// The configuration was validated, saved, and accepted.
    Accepted(ShellConfig),
    /// The configuration was rejected.
    Rejected(String),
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
    /// The updates are saved to the XDG config directory.
    pub fn new(settings: ShellConfig) -> Self {
        Self::with_path(settings, config_path())
    }

    /// Build the runtime with an explicit save path. Fixture tests use this.
    pub fn with_path(settings: ShellConfig, path: PathBuf) -> Self {
        let (work_tx, work_rx) = mpsc::channel::<(u64, ShellConfig)>();
        let (result_tx, result_rx) = mpsc::channel::<(u64, ConfigResult)>();
        std::thread::spawn(move || {
            while let Ok((generation, config)) = work_rx.recv() {
                let result = match config.validate() {
                    Err(message) => ConfigResult::Rejected(message),
                    Ok(()) => match save_to_path(&config, &path) {
                        Ok(()) => ConfigResult::Accepted(config),
                        Err(error) => ConfigResult::Rejected(error),
                    },
                };
                if result_tx.send((generation, result)).is_err() {
                    break;
                }
            }
        });
        Self {
            accepted: settings,
            generation: 0,
            pending: None,
            result_rx,
            work_tx,
        }
    }

    /// The accepted configuration.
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
    pub fn apply(&mut self, settings: ShellConfig) -> Result<u64, String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rshell-shell-config-{}-{}-{name}.json",
            std::process::id(),
            line!()
        ))
    }

    #[test]
    fn default_config_is_valid() {
        let config = ShellConfig::default();
        assert!(config.validate().is_ok());
        assert!(!config.shell.clipboard_history);
    }

    #[test]
    fn dock_limit_is_validated() {
        let mut config = ShellConfig::default();
        config.shell.dock_max_items = 0;
        assert!(config.validate().is_err());
        config.shell.dock_max_items = 21;
        assert!(config.validate().is_err());
        config.shell.dock_max_items = 20;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn favorites_are_backward_compatible_and_can_be_edited_while_saving() {
        let mut config: ShellConfig =
            serde_json::from_str(r#"{"shell":{"show_dock":true}}"#).unwrap();
        assert!(config.shell.dock_pins.is_empty());
        config.shell.dock_pins.push("org.example.Editor".to_owned());

        let path = temp_path("dock-favorites");
        let mut runtime = ShellConfigRuntime::with_path(ShellConfig::default(), path.clone());
        let mut invalid = config.clone();
        invalid
            .shell
            .dock_pins
            .push("org.example.Editor".to_owned());
        assert!(runtime.apply(invalid).is_err());
        runtime.apply(config).unwrap();
        let mut combined = runtime.desired().clone();
        combined.shell.show_launcher = true;
        runtime.apply(combined.clone()).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while runtime.poll_results().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "favorites save timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(runtime.settings(), &combined);
        let saved: ShellConfig =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, combined);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_empty_bar_output_is_rejected() {
        let mut config = ShellConfig::default();
        config.shell.bar_output = Some("   ".to_owned());
        assert!(config.validate().is_err());
    }

    #[test]
    fn a_saved_config_without_a_bar_output_uses_automatic_placement() {
        let config: ShellConfig = serde_json::from_str("{}").expect("parse config");
        assert_eq!(config.shell.bar_output, None);
        assert!(!config.shell.clipboard_history);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let body = r#"{"appearance":{"reduced_transparency":true,"high_contrast":false,"power_saver":false,"reduced_motion":false},"shell":{"clock_format":"twentyfourhour","date_display":"short","dock_max_items":8,"show_keyboard_layout":true,"show_volume":true,"show_brightness":true,"show_battery":true,"show_media":true,"show_tray":true,"show_dock":true,"show_launcher":true},"extra":1}"#;
        let path = temp_path("unknown");
        std::fs::write(&path, body).expect("write config");
        let result = load_from_path(&path);
        assert!(result.is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_unknown_clock_format_is_rejected() {
        let body = r#"{"clock_format":"banana"}"#;
        let parsed: Result<ClockFormat, _> = serde_json::from_str(body);
        assert!(parsed.is_err());
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = temp_path("round-trip");
        let mut config = ShellConfig::default();
        config.shell.clock_format = ClockFormat::TwelveHour;
        config.shell.date_display = DateDisplay::Long;
        config.shell.bar_output = Some("DP-2".to_owned());
        config.shell.show_dock = false;
        config.shell.clipboard_history = true;
        config.appearance.high_contrast = true;
        save_to_path(&config, &path).expect("save config");
        let loaded = load_from_path(&path).expect("load config");
        assert_eq!(loaded, config);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn accepts_and_omits_the_old_night_light_schedule_setting() {
        let settings: ShellSettings =
            serde_json::from_str(r#"{"night_light_schedule":true,"show_weather":true}"#).unwrap();
        assert!(settings.show_weather);
        assert!(
            !serde_json::to_string(&settings)
                .unwrap()
                .contains("night_light_schedule")
        );
    }

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let path = temp_path("missing");
        let _ = std::fs::remove_file(&path);
        let loaded = load_from_path(&path).expect("load config");
        assert_eq!(loaded, ShellConfig::default());
    }

    #[test]
    fn an_invalid_saved_config_is_rejected_on_load() {
        let path = temp_path("invalid");
        let mut config = ShellConfig::default();
        config.shell.dock_max_items = 0;
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&config).expect("serialize"),
        )
        .expect("write config");
        assert!(load_from_path(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn appearance_round_trips_through_preferences() {
        let preferences = Preferences {
            reduced_transparency: true,
            high_contrast: false,
            power_saver: true,
            reduced_motion: false,
        };
        let appearance = AppearanceSettings::from_preferences(&preferences);
        assert_eq!(appearance.to_preferences(), preferences);
    }

    #[test]
    fn the_runtime_rejects_an_invalid_update() {
        let mut runtime =
            ShellConfigRuntime::with_path(ShellConfig::default(), temp_path("runtime-invalid"));
        let mut config = ShellConfig::default();
        config.shell.dock_max_items = 0;
        assert!(runtime.apply(config).is_err());
    }

    #[test]
    fn the_runtime_accepts_a_valid_update() {
        let path = temp_path("runtime-valid");
        let mut runtime = ShellConfigRuntime::with_path(ShellConfig::default(), path.clone());
        let mut config = ShellConfig::default();
        config.shell.show_tray = false;
        let generation = runtime.apply(config).expect("apply config");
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
    }

    #[test]
    fn the_runtime_keeps_the_last_accepted_config_on_failure() {
        let dir = temp_path("runtime-failure");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create directory");
        // A directory in place of the file makes the save fail.
        let path = dir.join("shell.json");
        std::fs::create_dir_all(&path).expect("create directory in place of the file");
        let mut runtime = ShellConfigRuntime::with_path(ShellConfig::default(), path);
        let mut config = ShellConfig::default();
        config.shell.show_dock = false;
        runtime.apply(config).expect("apply config");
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
    }
}
