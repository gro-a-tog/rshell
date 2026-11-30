//! The shell configuration: reading it, applying it, and the result of saving it.

use gpui_kit::Context;

use crate::ui::osd::Mishap;
use crate::ui::shell::ShellApp;

impl ShellApp {
    /// The accepted shell configuration.
    pub fn shell_config(&self) -> &crate::services::shell_config::ShellConfig {
        &self.shell_config
    }

    /// Request a new shell configuration.
    ///
    /// The settings are validated before the request is sent. The accepted
    /// configuration changes only after the settings are saved.
    pub fn apply_shell_config(
        &mut self,
        mut config: crate::services::shell_config::ShellConfig,
    ) -> crate::Result<u64> {
        config
            .shell
            .dock_pins
            .clone_from(&self.shell_config_runtime.desired().shell.dock_pins);
        match self.shell_config_runtime.apply(config) {
            Ok(generation) => Ok(generation),
            Err(error) => {
                self.failure_history.record("Apply shell settings", &error);
                Err(error)
            }
        }
    }

    /// Poll the configuration worker and apply one accepted or rejected result.
    pub(in crate::ui) fn poll_shell_config_result(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::services::shell_config::ConfigResult> {
        let result = self.shell_config_runtime.poll_results()?;
        match &result {
            crate::services::shell_config::ConfigResult::Accepted(config) => {
                let appearance = config.appearance;
                let bar_output = config.shell.bar_output.clone();
                let clipboard_enabled = config.shell.clipboard_history;
                let was_clipboard_enabled = self.shell_config.shell.clipboard_history;
                self.shell_config = config.clone();
                self.refresh_dock();
                if let Some(launcher) = &self.launcher_entity {
                    launcher.update(cx, |_, cx| cx.notify());
                }
                self.tokens.set_preferences(appearance.to_preferences());
                self.sync_wallpaper_accent();
                if !config.shell.show_weather {
                    self.weather = None;
                }
                self.preferred_output = bar_output;
                self.sync_bar_output(cx);
                if clipboard_enabled && !was_clipboard_enabled {
                    self.start_clipboard_worker();
                } else if !clipboard_enabled && was_clipboard_enabled {
                    self.stop_clipboard_worker(cx);
                }
                if let Some(entity) = &self.settings_entity {
                    entity.update(cx, |panel, cx| {
                        if panel.pending {
                            panel.pending = false;
                            panel.status = Some("Applied".to_owned());
                        }
                        cx.notify();
                    });
                }
                cx.notify();
            }
            crate::services::shell_config::ConfigResult::Rejected(message) => {
                self.osd
                    .fail(Mishap::Settings, message.clone(), &mut self.failure_history);
                if let Some(entity) = &self.settings_entity {
                    entity.update(cx, |panel, cx| {
                        panel.pending = false;
                        panel.status = Some(format!("Error: {message}"));
                        cx.notify();
                    });
                }
                cx.notify();
            }
        }
        Some(result)
    }
}
