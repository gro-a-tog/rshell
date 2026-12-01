//! Scenarios of the shell root: its state, the command socket, volume, and the tokens of each surface.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use std::sync::mpsc;
use std::time::Duration;

use gpui_kit::TestAppContext;

use super::support::{
    DARK_WALLPAPER, FakeWpctl, LIGHT_WALLPAPER, create_shell, poll_volume_until,
    remove_scenario_files, report_surfaces, run_scenario, scenario_path, settled_bar_tokens,
    settled_tokens, show_wallpaper, shows_wpctl_stderr, start_volume_worker,
    wait_for_wallpaper_result,
};
use crate::services::command_server::{CommandMessage, CommandServer, connect_and_send_at};
use crate::services::hyprland::{Blur, OutputSurfaces, SurfaceLayout};
use crate::services::output_router::Area;
use crate::services::session::{Session, SessionUpdate};
use crate::services::state_sync::ConnectionStatus;
use crate::theme::Tokens;
use crate::ui::osd;
use crate::ui::shell::{BAR_NAMESPACE, LAUNCHER_NAMESPACE, ShellApp, backdrop};

#[gpui_kit::test]
fn test_ui_shell_command_error_ipc_failure_expires_and_keeps_diagnostics(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("ipc-feedback");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec & Check
        cx.update(|cx| -> Result<()> {
            shell.update(cx, |shell, cx| {
                let workspace = crate::domain::WorkspaceId::new(1);
                shell.coordinator.record_failure(
                    crate::domain::Action::FocusWorkspace(workspace),
                    crate::Error::custom("protocol error"),
                );
                shell.record_last_coordinator_failure();
                // The pill says what failed in plain words, and the chip of
                // the workspace is marked while it does.
                assert_eq!(
                    shell.osd.notice().map(osd::Notice::text).as_deref(),
                    Some("Couldn't switch to workspace 1")
                );
                assert_eq!(shell.failed_workspace(), Some(workspace));
                let deadline = shell.osd.deadline().ok_or("Should have a deadline")?;
                shell.sync_osd(deadline, cx);
                assert_eq!(shell.osd.notice(), None);
                assert_eq!(shell.failed_workspace(), None);
                // The raw error stays in Diagnostics.
                assert_eq!(
                    shell
                        .coordinator
                        .last_error()
                        .map(ToString::to_string)
                        .as_deref(),
                    Some("protocol error")
                );
                let report = shell.diagnostics_report();
                let failure = report.failures.first().ok_or("Should record the failure")?;
                assert_eq!(failure.action, "Focus workspace 1");
                assert_eq!(failure.message.to_string(), "protocol error");
                Ok(())
            })
        })?;
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_shell_handle_update_startup_without_compositor_stays_fail_closed(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("startup");
        let shell = create_shell(cx, &config_path)?;

        cx.update(|cx| {
            shell.update(cx, |shell, _cx| {
                assert_eq!(shell.status(), &ConnectionStatus::Connecting);
                assert!(shell.capture_controller.is_none());
                assert!(shell.overview_panel.is_none());
                assert!(!shell.clipboard_history_enabled());
            });
        });

        // -- Exec & Check
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_update(
                    SessionUpdate::Disconnected {
                        session: 0,
                        reason: crate::Error::custom("HYPRLAND_INSTANCE_SIGNATURE is not set")
                            .into(),
                        retrying: false,
                    },
                    cx,
                );
            });
            let shell = shell.read(cx);
            assert_eq!(
                shell.status(),
                &ConnectionStatus::Unavailable {
                    reason: crate::Error::custom("HYPRLAND_INSTANCE_SIGNATURE is not set").into(),
                    retrying: false,
                }
            );
            assert!(shell.capture_controller.is_none());
            assert!(shell.overview_panel.is_none());
        });

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn test_ui_shell_dispatch_command_request_cli_ping_and_settings_through_local_socket(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("cli");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec & Check
        let ping_dir =
            std::env::temp_dir().join(format!("rshell-scenario-ping-{}", std::process::id()));
        let ping_path = ping_dir.join("ping.sock");
        let (ping_tx, _ping_rx) = async_channel::bounded(1);
        let ping_server = CommandServer::bind_at(ping_path.clone())?;
        let ping_thread = std::thread::Builder::new()
            .spawn(move || ping_server.accept_one_with_dispatch(&ping_tx))?;
        let ping = connect_and_send_at(&ping_path, &CommandMessage::new(1, b"ping"))?;
        assert_eq!(ping.payload, b"pong");
        ping_thread
            .join()
            .map_err(|_| "Should join the ping server")??;
        assert!(!ping_path.exists());

        let settings_dir =
            std::env::temp_dir().join(format!("rshell-scenario-settings-{}", std::process::id()));
        let settings_path = settings_dir.join("settings.sock");
        let (dispatch_tx, dispatch_rx) = async_channel::bounded(1);
        let settings_server = CommandServer::bind_at(settings_path.clone())?;
        let settings_thread = std::thread::Builder::new()
            .spawn(move || settings_server.accept_one_with_dispatch(&dispatch_tx))?;
        let client_path = settings_path.clone();
        let client = std::thread::Builder::new().spawn(move || {
            connect_and_send_at(&client_path, &CommandMessage::new(1, b"settings"))
        })?;

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let (command, reply_tx) = loop {
            if let Ok(request) = dispatch_rx.try_recv() {
                break request;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the command server should dispatch the request"
            );
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(command, "settings");
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.dispatch_command_request(&command, reply_tx, cx);
            });
        });

        let response = client.join().map_err(|_| "Should join the CLI client")??;
        assert_eq!(response.payload, b"opened");
        settings_thread
            .join()
            .map_err(|_| "Should join the Settings server")??;
        assert!(!settings_path.exists());
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_some());
            assert!(shell.settings_entity.is_some());
        });

        let closed = cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        assert_eq!(closed, "closed");

        let _ = std::fs::remove_dir_all(ping_dir);
        let _ = std::fs::remove_dir_all(settings_dir);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_shell_dispatch_command_request_child_windows_open_and_close_without_nested_reads(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("child-windows");
        let shell = create_shell(cx, &config_path)?;
        let (launcher_reply, launcher_result) = mpsc::channel();

        // -- Exec & Check
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.shell_config.shell.clipboard_history = true;
                shell.dispatch_command_request("launcher", launcher_reply, cx);
                shell.toggle_clipboard_history(None, cx);
                shell.open_overview_panel(cx);
            });
        });
        assert_eq!(launcher_result.try_recv()?, "opened");
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.launcher_window.is_some());
            assert!(shell.launcher_entity.is_some());
            assert!(shell.clipboard_window.is_some());
            assert!(shell.clipboard_entity.is_some());
            assert!(shell.overview_panel.is_some());
            assert!(shell.overview.is_visible());
        });

        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_launcher(None, cx);
                shell.toggle_clipboard_history(None, cx);
                shell.toggle_overview(cx);
            });
        });
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.launcher_window.is_none());
            assert!(shell.launcher_entity.is_none());
            assert!(shell.clipboard_window.is_none());
            assert!(shell.clipboard_entity.is_none());
            assert!(shell.overview_panel.is_none());
            assert!(!shell.overview.is_visible());
        });

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_shell_poll_volume_results_without_audio_server_is_unavailable_and_keeps_wpctl_out_of_bar(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        use crate::services::diagnostics::Availability;

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("volume-unavailable");
        let shell = create_shell(cx, &config_path)?;
        start_volume_worker(
            cx,
            &shell,
            FakeWpctl {
                failing: &["get-volume", "set-volume"],
            },
        )?;

        // -- Exec
        let volume_unavailable = |shell: &ShellApp| {
            shell.diagnostics_report().features.iter().any(|feature| {
                feature.name == "Volume" && feature.availability == Availability::Unavailable
            })
        };
        poll_volume_until(cx, &shell, volume_unavailable)?;

        // -- Check
        let (osd, volume, report) = cx.read(|cx| {
            let shell = shell.read(cx);
            (
                shell.osd.notice().map(osd::Notice::text),
                shell.device_state().volumes().next().cloned(),
                shell.diagnostics_report(),
            )
        });
        assert_eq!(osd, None);
        assert_eq!(volume, None);
        let volume_row = report
            .features
            .iter()
            .find(|feature| feature.name == "Volume")
            .ok_or("Should report volume in Diagnostics")?;
        assert!(shows_wpctl_stderr(&volume_row.detail), "{volume_row:?}");
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_shell_adjust_volume_failed_change_is_reported_without_wpctl_output(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("volume-change-failed");
        let shell = create_shell(cx, &config_path)?;
        start_volume_worker(
            cx,
            &shell,
            FakeWpctl {
                failing: &["set-volume"],
            },
        )?;
        let volume = |shell: &ShellApp| shell.device_state().volumes().next().map(|v| v.volume);
        poll_volume_until(cx, &shell, |shell| volume(shell) == Some(50))?;

        // -- Exec
        cx.update(|cx| shell.update(cx, |shell, _| shell.adjust_volume(5)));
        poll_volume_until(cx, &shell, |shell| shell.osd.notice().is_some())?;

        // -- Check
        let (osd, volume, report) = cx.read(|cx| {
            let shell = shell.read(cx);
            (
                shell
                    .osd
                    .notice()
                    .map(osd::Notice::text)
                    .unwrap_or_default(),
                volume(shell),
                shell.diagnostics_report(),
            )
        });
        assert!(!shows_wpctl_stderr(&osd), "{osd:?}");
        assert_eq!(volume, Some(50));
        assert!(
            report
                .failures
                .iter()
                .any(|failure| shows_wpctl_stderr(&failure.message.to_string())),
            "{:?}",
            report.failures
        );
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_shell_watch_outside_click_offline_shell_starts_no_display_helper(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("no-display-helper");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec
        // The system menu is a popup that a click outside closes. On a
        // display, the shell puts a click target behind it.
        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
        cx.run_until_parked();

        // -- Check
        // The offline shell was given no display, whatever WAYLAND_DISPLAY
        // holds, so it starts no helper that would connect to one.
        cx.read(|cx| -> Result<()> {
            let shell = shell.read(cx);
            shell
                .system_menu_window
                .ok_or("Should open the system menu")?;
            assert_eq!(shell.display_socket, None);
            assert!(shell.popup_backdrops.is_empty());
            Ok(())
        })?;

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn test_ui_shell_backdrop_tokens_light_wallpaper_draws_a_thinner_bar_than_a_dark_one(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("backdrop-light-dark");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        let assumed = cx.read(|cx| shell.read(cx).tokens().opacity);
        report_surfaces(cx, &shell, &[], Blur::Off);

        // -- Exec
        show_wallpaper(cx, &shell, &image_path, DARK_WALLPAPER)?;
        let over_dark = settled_bar_tokens(cx, &shell)?;
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;
        let over_light = settled_bar_tokens(cx, &shell)?;

        // -- Check
        assert!(over_light.opacity.glass < over_dark.opacity.glass);
        assert!(over_light.opacity.frost < over_dark.opacity.frost);
        assert!(over_dark.opacity.glass <= assumed.glass);
        // The tint rose only as far as each wallpaper needs, and the
        // bar's text reads over it.
        for (tokens, wallpaper) in [(&over_dark, DARK_WALLPAPER), (&over_light, LIGHT_WALLPAPER)] {
            let [red, green, blue] = wallpaper;
            let behind = crate::theme::Color::from_rgb(red, green, blue);
            let shown = tokens.ambient.background.over(behind);
            for ink in [tokens.text.glass, tokens.text.glass_2] {
                assert_eq!(ink.alpha, 255);
                assert!(ink.contrast_ratio(shown) >= crate::theme::MIN_TEXT_CONTRAST);
            }
        }
        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn test_ui_shell_backdrop_tokens_window_under_the_bar_raises_it_to_the_worst_case_until_it_leaves(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("backdrop-window");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        let assumed = cx.read(|cx| shell.read(cx).tokens().opacity.glass);
        report_surfaces(cx, &shell, &[], Blur::Off);
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;
        let alone = settled_bar_tokens(cx, &shell)?.opacity.glass;
        assert!(alone < assumed);

        // -- Exec & Check
        // A floating window is dragged up until it lies under the bar.
        report_surfaces(cx, &shell, &[Area::new(100, 20, 300, 200)], Blur::Off);
        let (_, moving) = cx.read(|cx| shell.read(cx).backdrop_tokens(BAR_NAMESPACE, None));
        assert!(moving, "the tint should fade to the worst case, not jump");
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, assumed);
        // It is dragged back down, and the bar thins again.
        report_surfaces(cx, &shell, &[Area::new(100, 36, 300, 200)], Blur::Off);
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, alone);
        // Without rshell's wallpaper surface on the output, something else
        // is the wallpaper there.
        let bare = SurfaceLayout {
            outputs: vec![OutputSurfaces {
                name: "TEST-1".to_owned(),
                size: [1280, 720],
                windows: Vec::new(),
                layers: vec![(BAR_NAMESPACE.to_owned(), Area::new(0, 0, 1280, 36))],
            }],
            blur: Blur::Off,
        };
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_update(SessionUpdate::SurfaceLayout { layout: Some(bare) }, cx);
            });
        });
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, assumed);
        report_surfaces(cx, &shell, &[], Blur::Off);
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, alone);
        // When the compositor stops answering, nothing is proven any more.
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_update(SessionUpdate::SurfaceLayout { layout: None }, cx);
            });
        });
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, assumed);
        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn test_ui_shell_backdrop_tokens_window_within_the_blur_reach_counts_unless_the_blur_is_xray(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("backdrop-reach");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        let assumed = cx.read(|cx| shell.read(cx).tokens().opacity.glass);
        let blur = |xray| Blur::Kawase {
            reach: 31,
            xray,
            tone: crate::theme::BlurTone {
                contrast: 1.,
                brightness: 1.,
                vibrancy: 0.,
                noise: 0.,
            },
        };
        // A tiled window that starts on the row below the bar.
        let tiled = [Area::new(0, 36, 1280, 684)];
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;

        // -- Exec & Check
        // The live blur mixes the window into what is behind the bar.
        report_surfaces(cx, &shell, &tiled, blur(false));
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, assumed);
        // An xray blur mixes in only the wallpaper.
        report_surfaces(cx, &shell, &tiled, blur(true));
        let xray = settled_bar_tokens(cx, &shell)?.opacity.glass;
        assert!(xray < assumed);
        // A window farther away than the blur reaches does not count.
        report_surfaces(cx, &shell, &[Area::new(0, 80, 1280, 640)], blur(false));
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, xray);
        // A blur whose colours cannot be bounded proves nothing.
        report_surfaces(cx, &shell, &[], Blur::Unknown);
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, assumed);
        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn test_ui_shell_backdrop_tokens_panel_is_checked_behind_its_card_not_behind_its_shadow_room(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("backdrop-card");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        let assumed = cx.read(|cx| shell.read(cx).tokens().opacity.frost);
        // The launcher's 520x440 card at 380,140, on a surface with 32 px at
        // each side, 20 px above, and 44 px below for its shadow.
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell
                    .backdrops
                    .set_card_inset(LAUNCHER_NAMESPACE, [20, 32, 44, 32]);
            })
        });
        let report = |cx: &mut TestAppContext, window: Area| {
            let layout = SurfaceLayout {
                outputs: vec![OutputSurfaces {
                    name: "TEST-1".to_owned(),
                    size: [1280, 720],
                    windows: vec![window],
                    layers: vec![
                        (
                            backdrop::WALLPAPER_NAMESPACE.to_owned(),
                            Area::new(0, 0, 1280, 720),
                        ),
                        (LAUNCHER_NAMESPACE.to_owned(), Area::new(348, 120, 584, 504)),
                    ],
                }],
                blur: Blur::Off,
            };
            cx.update(|cx| {
                shell.update(cx, |shell, cx| {
                    shell.handle_update(
                        SessionUpdate::SurfaceLayout {
                            layout: Some(layout),
                        },
                        cx,
                    );
                });
            });
        };
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;

        // -- Exec & Check
        // A window under the shadow at the card's left is not behind its text.
        report(cx, Area::new(340, 300, 30, 60));
        let beside = settled_tokens(cx, &shell, LAUNCHER_NAMESPACE)?
            .opacity
            .frost;
        assert!(beside < assumed);
        // A window under the card is.
        report(cx, Area::new(400, 300, 100, 100));
        assert_eq!(
            settled_tokens(cx, &shell, LAUNCHER_NAMESPACE)?
                .opacity
                .frost,
            assumed
        );
        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn test_ui_shell_backdrop_tokens_slideshow_advance_measures_the_new_wallpaper(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("backdrop-slideshow");
        let shell = create_shell(cx, &config_path)?;
        let folder = config_path.with_extension("slides");
        std::fs::create_dir_all(&folder)?;
        let solid = |[red, green, blue]: [u8; 3]| {
            image::RgbImage::from_pixel(64, 36, image::Rgb([red, green, blue]))
        };
        solid(LIGHT_WALLPAPER).save(folder.join("a.png"))?;
        solid(DARK_WALLPAPER).save(folder.join("b.png"))?;
        report_surfaces(cx, &shell, &[], Blur::Off);
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.apply_wallpaper_slideshow(folder.to_string_lossy().into_owned(), 30)
            })
        })?;
        let first = wait_for_wallpaper_result(cx, &shell)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(first, cx)));
        let over_first = settled_bar_tokens(cx, &shell)?.opacity.glass;

        // -- Exec
        let advanced = cx.update(|cx| {
            shell.update(cx, |shell, _| {
                // Make the interval due without waiting in the test.
                shell.wallpaper_runtime.slideshow_interval = Some(0);
                shell.wallpaper_runtime.advance_slideshow()
            })
        });
        advanced.ok_or("Should advance the slideshow")?;
        let second = wait_for_wallpaper_result(cx, &shell)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(second, cx)));
        let over_second = settled_bar_tokens(cx, &shell)?.opacity.glass;

        // -- Check
        // The first frame is light and the second dark, so the bar thickens.
        assert!(over_second > over_first, "{over_first} then {over_second}");
        let _ = std::fs::remove_dir_all(&folder);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn test_ui_shell_backdrop_tokens_solid_preferences_and_the_switch_keep_the_worst_case(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        use crate::services::wallpaper::WallpaperFit;
        use crate::theme::{Meniscus, Preferences};

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("backdrop-solid");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        let assumed = cx.read(|cx| shell.read(cx).tokens().opacity.glass);
        report_surfaces(cx, &shell, &[], Blur::Off);
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;
        assert!(settled_bar_tokens(cx, &shell)?.opacity.glass < assumed);
        let set_tokens = |cx: &mut TestAppContext, tokens: Tokens| {
            cx.update(|cx| shell.update(cx, |shell, _| shell.tokens = tokens));
            // The next report works the backdrops out under the new tokens.
            report_surfaces(cx, &shell, &[Area::new(0, 400, 10, 10)], Blur::Off);
            report_surfaces(cx, &shell, &[], Blur::Off);
        };

        // -- Exec & Check
        // Reduced transparency and high contrast stay solid over a light
        // wallpaper.
        for preferences in [
            Preferences {
                reduced_transparency: true,
                ..Preferences::default()
            },
            Preferences {
                high_contrast: true,
                ..Preferences::default()
            },
        ] {
            set_tokens(cx, Tokens::new(Meniscus::default(), preferences));
            let tokens = settled_bar_tokens(cx, &shell)?;
            assert_eq!(tokens.ambient.background.alpha, 255, "{preferences:?}");
            assert_eq!(tokens.frost.background.alpha, 255, "{preferences:?}");
        }
        // `measure_wallpaper = false` in tokens.toml turns measuring off.
        let mut meniscus = Meniscus::default();
        meniscus.contrast.measure_wallpaper = false;
        set_tokens(cx, Tokens::new(meniscus, Preferences::default()));
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, assumed);
        // A wallpaper that leaves part of the bar uncovered proves nothing
        // about that part: a square image fitted inside a wide output.
        set_tokens(cx, Tokens::default());
        assert!(settled_bar_tokens(cx, &shell)?.opacity.glass < assumed);
        image::RgbImage::from_pixel(36, 36, image::Rgb(LIGHT_WALLPAPER)).save(&image_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.apply_wallpaper_static_user_with(
                    image_path.to_string_lossy().into_owned(),
                    WallpaperFit::Fit,
                )
            })
        });
        let fitted = wait_for_wallpaper_result(cx, &shell)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(fitted, cx)));
        assert_eq!(settled_bar_tokens(cx, &shell)?.opacity.glass, assumed);
        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn test_ui_shell_backdrop_tokens_polls_the_compositor_only_while_a_window_could_change_a_tint(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        use crate::services::session::{SessionConfig, tests::Fixture};
        use crate::theme::{Meniscus, Preferences};

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("backdrop-poll");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        // The surface worker asks this compositor for the layout, and it
        // counts the requests.
        let compositor = Fixture::start()?;
        let session = Session::start(SessionConfig {
            paths: Some(compositor.paths()),
        })?;
        cx.update(|cx| shell.update(cx, |shell, _| shell.session = session));
        let polls = |cx: &mut TestAppContext| {
            shell.read_with(cx, |shell, _| shell.session.polls_surfaces())
        };
        // The layout requests in three poll intervals, once the bar's tint
        // has settled and the requests in flight have arrived.
        let reads = |cx: &mut TestAppContext| -> Result<usize> {
            settled_bar_tokens(cx, &shell)?;
            std::thread::sleep(Duration::from_millis(150));
            let before = compositor.surface_reads();
            std::thread::sleep(Duration::from_millis(750));
            Ok(compositor.surface_reads() - before)
        };
        let mut unmeasured = Meniscus::default();
        unmeasured.contrast.measure_wallpaper = false;

        // -- Exec
        // Measuring is off, over a pale wallpaper.
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.tokens = Tokens::new(unmeasured, Preferences::default());
            });
        });
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;
        report_surfaces(cx, &shell, &[], Blur::Off);
        let measuring_off = reads(cx)?;

        // Measuring is on, over a black wallpaper: it asks for the tints the
        // assumed backdrop asks for.
        cx.update(|cx| shell.update(cx, |shell, _| shell.tokens = Tokens::default()));
        show_wallpaper(cx, &shell, &image_path, [0, 0, 0])?;
        report_surfaces(cx, &shell, &[Area::new(0, 400, 10, 10)], Blur::Off);
        let nothing_to_gain = reads(cx)?;

        // Measuring is on, over a pale wallpaper: a window that reaches the
        // bar would raise its tint.
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;
        let pale = reads(cx)?;
        // The window lies under the bar. When it leaves, the tint drops.
        report_surfaces(cx, &shell, &[Area::new(100, 20, 300, 200)], Blur::Off);
        settled_bar_tokens(cx, &shell)?;
        let polls_under_window = polls(cx);
        // The compositor stops answering, so nothing can be proven.
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_update(SessionUpdate::SurfaceLayout { layout: None }, cx);
            });
        });
        let polls_without_layout = polls(cx);

        // -- Check
        assert_eq!(
            [measuring_off, nothing_to_gain],
            [0, 0],
            "layout reads in three polls; over the pale wallpaper: {pale}"
        );
        assert!((2..=4).contains(&pale), "{pale} reads in three polls");
        assert!(polls_under_window);
        assert!(!polls_without_layout);
        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}
