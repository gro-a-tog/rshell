//! Activating a tray item.

use crate::ui::shell::ShellApp;

impl ShellApp {
    /// Activate one tray item. The item service owns the action, so the call
    /// runs on the tray worker.
    pub fn activate_tray_item(
        &mut self,
        identity: crate::services::tray_dock_state::TrayItemIdentity,
    ) {
        if let Some(worker) = &self.tray_worker {
            if let Err(error) =
                worker
                    .cmd_tx
                    .send(crate::services::tray_worker::TrayCommand::Activate(
                        identity,
                    ))
            {
                self.failure_history.record(
                    "Activate system tray item",
                    crate::Error::custom_from_err(error),
                );
            }
        } else {
            self.failure_history.record(
                "Activate system tray item",
                crate::Error::custom("the system tray worker is not running"),
            );
        }
    }
}
