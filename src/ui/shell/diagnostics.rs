//! The report the Diagnostics page shows.

use std::sync::PoisonError;

use crate::ui::shell::ShellApp;

impl ShellApp {
    /// Build a diagnostics report from confirmed runtime state.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    pub fn diagnostics_report(&self) -> crate::services::diagnostics::DiagnosticsReport {
        use crate::services::diagnostics::{
            Availability, ConnectionReport, DiagnosticsReport, FeatureReport, OutputReport, Worker,
        };

        let connection = ConnectionReport::from_status(&self.status);
        let bar_output = self.current_bar_output();
        let outputs_stale = !matches!(
            self.status,
            crate::services::state_sync::ConnectionStatus::Connected
        );
        let outputs = self
            .output_router
            .outputs()
            .map(|route| OutputReport {
                name: route.name().to_owned(),
                focused: route.focused(),
                carries_bar: bar_output.as_deref() == Some(route.name()),
                logical_width: route.logical_width().map(|width| width.round() as u32),
                stale: outputs_stale,
            })
            .collect();

        // Nothing starts a worker again after its start failed, so its feature
        // is unavailable whatever its own state says.
        let failed_to_start = |worker, feature: &str| {
            self.failure_history.start_failure(worker).map(|reason| {
                FeatureReport::new(feature, Availability::Unavailable, reason.to_string())
            })
        };

        let mut features = Vec::new();
        let clipboard = match &self.clipboard_status {
            crate::services::clipboard_history::ClipboardStatus::Disabled => FeatureReport::new(
                "Clipboard history",
                Availability::Disabled,
                "Enable it in Settings > Shell; entries stay in memory",
            ),
            crate::services::clipboard_history::ClipboardStatus::Starting => FeatureReport::new(
                "Clipboard history",
                Availability::Pending,
                "Waiting for the compositor selection protocol",
            ),
            crate::services::clipboard_history::ClipboardStatus::Ready => FeatureReport::new(
                "Clipboard history",
                Availability::Ready,
                format!(
                    "{}; stored only in memory",
                    crate::ui::clipboard::entry_count(self.clipboard_history.len())
                ),
            ),
            crate::services::clipboard_history::ClipboardStatus::Unavailable(reason) => {
                FeatureReport::new(
                    "Clipboard history",
                    Availability::Unavailable,
                    reason.to_string(),
                )
            }
            crate::services::clipboard_history::ClipboardStatus::TransferFailed(reason) => {
                FeatureReport::new(
                    "Clipboard history",
                    Availability::Degraded,
                    reason.to_string(),
                )
            }
        };
        features.push(clipboard);

        let (tracked, unread) = {
            let coordinator = self
                .notification_coordinator
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let state = coordinator.state();
            (state.tracked_count(), state.unread_count())
        };
        let notification_status = self
            .notification_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let notification_feature =
            FeatureReport::from_notification_status(&notification_status, tracked, unread);
        features.push(
            failed_to_start(Worker::Notifications, "Notifications").unwrap_or(notification_feature),
        );

        if self.shell_config.shell.show_tray {
            let visible_trays = self.tray_dock.trays().filter(|entry| entry.visible).count();
            let tray_feature = FeatureReport::from_tray_status(&self.tray_status, visible_trays);
            features.push(failed_to_start(Worker::Tray, "System tray").unwrap_or(tray_feature));
        } else {
            features.push(FeatureReport::new(
                "System tray",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.launcher_catalog_loaded {
            features.push(FeatureReport::new(
                "Application launcher",
                Availability::Ready,
                format!("{} desktop entries", self.app_catalog.len()),
            ));
        } else {
            features.push(
                failed_to_start(Worker::Launcher, "Application launcher").unwrap_or_else(|| {
                    FeatureReport::new(
                        "Application launcher",
                        Availability::Pending,
                        "Discovering XDG desktop entries",
                    )
                }),
            );
        }

        if self.shell_config.shell.show_dock {
            features.push(FeatureReport::new(
                "Dock",
                Availability::Ready,
                format!("{} running applications", self.dock_apps.len()),
            ));
        } else {
            features.push(FeatureReport::new(
                "Dock",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_media {
            features.push(
                failed_to_start(Worker::Media, "Media playback").unwrap_or_else(|| {
                    FeatureReport::new(
                        "Media playback",
                        Availability::Ready,
                        format!(
                            "{} active MPRIS players",
                            self.device_state.media_players().count()
                        ),
                    )
                }),
            );
        } else {
            features.push(FeatureReport::new(
                "Media playback",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_volume {
            if let Some(row) = failed_to_start(Worker::Volume, "Volume") {
                features.push(row);
            } else if let Some(volume) = self.device_state.volumes().next() {
                features.push(FeatureReport::new(
                    "Volume",
                    Availability::Ready,
                    format!("{}% effective volume", volume.effective_volume()),
                ));
            } else if let Some(error) = &self.volume_error {
                features.push(FeatureReport::new(
                    "Volume",
                    Availability::Unavailable,
                    error.to_string(),
                ));
            } else {
                features.push(FeatureReport::new(
                    "Volume",
                    Availability::Pending,
                    "Waiting for the default audio sink",
                ));
            }
        } else {
            features.push(FeatureReport::new(
                "Volume",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_brightness {
            let mut outputs = self.output_router.outputs().peekable();
            if let Some(row) = failed_to_start(Worker::Backlight, "Screen brightness") {
                features.push(row);
            } else if outputs.peek().is_none() || self.availability.command_session().is_none() {
                features.push(FeatureReport::new(
                    "Screen brightness",
                    Availability::Pending,
                    "Waiting for confirmed displays",
                ));
            } else {
                for output in outputs {
                    let (availability, detail) = match self.display_brightness.get(output.name()) {
                        Some(Ok(reading)) => (
                            Availability::Ready,
                            if reading.software {
                                format!("{}% (software)", reading.percent)
                            } else {
                                format!("{}%", reading.percent)
                            },
                        ),
                        Some(Err(error)) => (Availability::Unavailable, error.to_string()),
                        None => (Availability::Pending, "Checking display brightness".into()),
                    };
                    features.push(FeatureReport::new(
                        format!("Brightness · {}", output.name()),
                        availability,
                        detail,
                    ));
                }
            }
        } else {
            features.push(FeatureReport::new(
                "Screen brightness",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        // The sensors thread and the network watcher have a row only when
        // they failed to start.
        features.extend(failed_to_start(Worker::Sensors, "Sensors"));
        features.extend(failed_to_start(Worker::Network, "Network"));

        if self.shell_config.shell.show_battery {
            if let Some(row) = failed_to_start(Worker::Battery, "Battery") {
                features.push(row);
            } else if let Some(battery) = self.device_state.battery() {
                let mut detail = format!("{}%", battery.percentage);
                if battery.charging {
                    detail.push_str(" charging");
                }
                features.push(FeatureReport::new("Battery", Availability::Ready, detail));
            } else if self.battery_unavailable {
                features.push(FeatureReport::new(
                    "Battery",
                    Availability::Unavailable,
                    "No battery device is available",
                ));
            } else {
                features.push(FeatureReport::new(
                    "Battery",
                    Availability::Pending,
                    "Waiting for a battery reading",
                ));
            }
        } else {
            features.push(FeatureReport::new(
                "Battery",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        let wallpaper_settings = &self.wallpaper_runtime.accepted.settings;
        let wallpaper_configured = wallpaper_settings.static_path.is_some()
            || wallpaper_settings.slideshow_folder.is_some();
        let (wallpaper_availability, wallpaper_detail) = if self.background_image.is_some() {
            (
                Availability::Ready,
                format!("Image loaded on {} outputs", self.background_surfaces.len()),
            )
        } else if self.wallpaper_slideshow_active() {
            (Availability::Ready, "Slideshow is active".to_owned())
        } else if wallpaper_configured {
            (
                Availability::Pending,
                "Waiting for the configured wallpaper image".to_owned(),
            )
        } else {
            (Availability::Ready, "No wallpaper is selected".to_owned())
        };
        features.push(FeatureReport::new(
            "Wallpaper",
            wallpaper_availability,
            wallpaper_detail,
        ));
        features.push(FeatureReport::new(
            "Overview capture",
            Availability::Unavailable,
            "Per-window capture stays disabled until compositor identity binding is available",
        ));

        let failures = self.failure_history.entries().cloned().collect();

        DiagnosticsReport {
            connection,
            outputs,
            features,
            failures,
        }
    }
}
