//! Brightness, volume, media, and Keep Awake.

use gpui_kit::Context;

use crate::ui::osd::Mishap;
use crate::ui::shell::ShellApp;

impl ShellApp {
    /// Adjust brightness by delta (positive = up, negative = down).
    pub fn adjust_brightness(&mut self, delta: i8) {
        if let Some(worker) = &self.backlight_worker {
            if let Err(error) =
                worker
                    .cmd_tx
                    .send(crate::services::backlight_worker::BacklightCommand::Adjust(
                        delta,
                    ))
            {
                self.failure_history.record(
                    "Adjust screen brightness",
                    crate::Error::custom_from_err(error),
                );
            }
        } else {
            self.failure_history.record(
                "Adjust screen brightness",
                crate::Error::custom("the brightness worker is not running"),
            );
        }
    }

    pub fn brightness_level(&self) -> Option<u8> {
        self.brightness_level
    }

    pub(in crate::ui) fn refresh_display_brightness(&mut self) {
        if !self.shell_config.shell.show_brightness {
            return;
        }
        let outputs: Vec<_> = self
            .output_router
            .outputs()
            .map(|output| output.name().to_owned())
            .collect();
        self.display_brightness
            .retain(|name, _| outputs.contains(name));
        if let Some(worker) = &self.backlight_worker {
            let _ = worker
                .cmd_tx
                .send(crate::services::backlight_worker::BacklightCommand::ReadOutputs(outputs));
        }
    }

    pub(in crate::ui) fn adjust_display_brightness(&mut self, output: &str, steps: i8) {
        if steps == 0
            || !self.shell_config.shell.show_brightness
            || !self
                .output_router
                .outputs()
                .any(|route| route.name() == output)
            || !self
                .display_brightness
                .get(output)
                .is_some_and(Result::is_ok)
        {
            return;
        }
        if let Some(worker) = &self.backlight_worker {
            let _ = worker.cmd_tx.send(
                crate::services::backlight_worker::BacklightCommand::AdjustOutput {
                    output: output.to_owned(),
                    delta: steps.saturating_mul(10),
                },
            );
        }
    }

    /// Apply every result the volume worker has published since the last poll.
    pub(in crate::ui) fn poll_volume_results(&mut self, cx: &mut Context<Self>) {
        let Some(worker) = &self.volume_worker else {
            return;
        };
        while let Ok(result) = worker.result_rx.try_recv() {
            let adjusted = matches!(
                &result,
                crate::services::volume_worker::VolumeResult::Adjusted(_)
            );
            match result {
                crate::services::volume_worker::VolumeResult::Reading(r)
                | crate::services::volume_worker::VolumeResult::Adjusted(r) => {
                    let pct = r.percentage();
                    let changed =
                        self.device_state.volumes().next().is_some_and(|volume| {
                            volume.volume != pct || volume.is_muted() != r.muted
                        });
                    self.device_state
                        .set_volume("@DEFAULT_AUDIO_SINK@".to_owned(), pct);
                    self.device_state.set_muted("@DEFAULT_AUDIO_SINK@", r.muted);
                    if adjusted || changed {
                        self.osd.show(if r.muted {
                            "Volume muted".to_owned()
                        } else {
                            format!("Volume {pct}%")
                        });
                    }
                    self.volume_error = None;
                    cx.notify();
                }
                // The volume indicator and Diagnostics show this state. The
                // worker reports it on every poll, so it never reaches the OSD.
                crate::services::volume_worker::VolumeResult::Unavailable(error) => {
                    self.device_state.remove_volume("@DEFAULT_AUDIO_SINK@");
                    self.failure_history.record("Read or adjust volume", &error);
                    self.volume_error = Some(error);
                    cx.notify();
                }
                // The backend's own output stays in Diagnostics.
                crate::services::volume_worker::VolumeResult::AdjustFailed(error) => {
                    self.osd
                        .fail(Mishap::Volume, &error, &mut self.failure_history);
                    cx.notify();
                }
            }
        }
    }

    pub fn adjust_volume(&mut self, delta: i8) {
        if let Some(worker) = &self.volume_worker {
            if let Err(error) = worker
                .cmd_tx
                .send(crate::services::volume_worker::VolumeCommand::Adjust(delta))
            {
                self.failure_history
                    .record("Adjust volume", crate::Error::custom_from_err(error));
            }
        } else {
            self.failure_history.record(
                "Adjust volume",
                crate::Error::custom("the volume worker is not running"),
            );
        }
    }

    /// Request a confirmed play or pause toggle for one player.
    pub fn media_play_pause(&mut self, player: String) {
        if let Some(worker) = &self.media_worker {
            if let Err(error) =
                worker
                    .cmd_tx
                    .send(crate::services::mpris_worker::MediaCommand::PlayPause(
                        player,
                    ))
            {
                self.failure_history.record(
                    "Control media playback",
                    crate::Error::custom_from_err(error),
                );
            }
        } else {
            self.failure_history.record(
                "Control media playback",
                crate::Error::custom("the media worker is not running"),
            );
        }
    }

    pub fn device_state(&self) -> &crate::services::device_state::DeviceServiceState {
        &self.device_state
    }

    pub(in crate::ui) fn toggle_keep_awake(&mut self, cx: &mut Context<Self>) {
        if self.keep_awake.take().is_some() {
            cx.notify();
            return;
        }
        if self.keep_awake_pending {
            return;
        }
        self.keep_awake_pending = true;
        let result = cx
            .background_executor()
            .spawn(async { crate::services::keep_awake::acquire() });
        cx.spawn(async move |shell, cx| {
            let result = result.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.keep_awake_pending = false;
                match result {
                    Ok(inhibitor) => shell.keep_awake = Some(inhibitor),
                    Err(error) => {
                        let error = crate::Error::from(error);
                        shell
                            .osd
                            .fail(Mishap::KeepAwake, &error, &mut shell.failure_history);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
