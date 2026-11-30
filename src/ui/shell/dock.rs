//! The dock's applications and their pins.

use gpui_kit::Context;

use crate::domain::WindowId;
use crate::ui::osd::Mishap;
use crate::ui::shell::ShellApp;

impl ShellApp {
    /// Rebuild the dock from the confirmed compositor state.
    ///
    /// The dock shows the running windows. A window without a class cannot be
    /// grouped, so it stays out of the dock.
    pub fn refresh_dock(&mut self) {
        let windows: Vec<crate::services::dock::CompositorWindow> = self
            .state()
            .windows()
            .map(|window| crate::services::dock::CompositorWindow {
                class: window.app_id().unwrap_or_default().to_owned(),
                address: window.id().as_str().to_owned(),
            })
            .collect();
        self.dock_apps = crate::services::dock::build_dock(
            &windows,
            &self.app_catalog,
            &self.shell_config.shell.dock_pins,
        );
    }

    pub(in crate::ui) fn toggle_dock_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let pinned = self
            .shell_config_runtime
            .desired()
            .shell
            .dock_pins
            .iter()
            .any(|pin| pin == id);
        self.set_dock_pin(id, !pinned, cx);
    }

    pub(in crate::ui) fn set_dock_pin(&mut self, id: &str, pinned: bool, cx: &mut Context<Self>) {
        let mut next = self.shell_config_runtime.desired().clone();
        let pins = &mut next.shell.dock_pins;
        if pinned {
            if self.app_catalog.get(id).is_none() || pins.iter().any(|pin| pin == id) {
                return;
            }
            pins.push(id.to_owned());
        } else {
            let Some(index) = pins.iter().position(|pin| pin == id) else {
                return;
            };
            pins.remove(index);
        }
        if let Err(error) = self.shell_config_runtime.apply(next) {
            self.osd
                .fail(Mishap::DockFavorites, &error, &mut self.failure_history);
            cx.notify();
        }
    }

    /// Activate one dock application.
    ///
    /// A running application focuses its window through the compositor. An
    /// application without a running window starts its desktop entry.
    pub fn activate_dock_app(&mut self, key: &str) {
        let app = self.dock_apps.iter().find(|app| app.key == key).cloned();
        let Some(app) = app else {
            return;
        };
        if let Some(window) = app.preferred_window(self.state().focused_window()) {
            self.request_window_action(WindowId::new(window.address.clone()), true);
            return;
        }
        if let Some(entry) = &app.desktop_entry {
            self.launch_desktop_entry(entry.clone(), false);
        }
    }
}
