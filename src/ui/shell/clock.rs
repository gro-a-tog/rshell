//! The time and the date the bar shows.

use crate::ui::bar;
use crate::ui::shell::ShellApp;

impl ShellApp {
    /// The local wall-clock time as `HH:MM`.
    pub fn time(&self) -> String {
        bar::format_time(self.clock, self.shell_config.shell.clock_format)
    }

    pub(in crate::ui) fn date(
        &self,
        display: crate::services::shell_config::DateDisplay,
    ) -> Option<String> {
        bar::format_date(self.clock, display)
    }
}
