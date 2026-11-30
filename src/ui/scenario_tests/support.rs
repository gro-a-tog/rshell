//! Offline application scenarios.
//!
//! These tests exercise the production shell state, Settings workflow, local
//! command socket, and notification history without a compositor or session
//! bus. Live compositor acceptance remains a separate gate.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use std::path::{Path, PathBuf};
use std::sync::{PoisonError, mpsc};
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Context, Entity, IntoElement, MouseButton, Render,
    TestAppContext, Window, WindowBounds, WindowOptions, prelude::*, px, size,
};

use crate::domain::{Notification, NotificationId, WindowId, WorkspaceId};
use crate::services::app_launcher::{LauncherCommand, LauncherResult};
use crate::services::command_server::{CommandMessage, CommandServer, connect_and_send_at};
use crate::services::default_apps::Category;
use crate::services::default_apps::fake::{FakeBackend, GIO_STDERR, ManualWorker};
use crate::services::file_chooser;
use crate::services::hyprland::{Blur, OutputSurfaces, SurfaceLayout};
use crate::services::output_router::Area;
use crate::services::session::{Session, SessionUpdate};
use crate::services::shell_config::{ClockFormat, ConfigResult, Knob};
use crate::services::state_sync::ConnectionStatus;
use crate::theme::{ControlState, MaterialType, Tokens, controls, materials};
use crate::ui::background::{wallpaper_overscan, wallpaper_size};
use crate::ui::clipboard::ClipboardHistoryWindow;
use crate::ui::launcher::LauncherView;
use crate::ui::osd::Mishap;
use crate::ui::settings::{DefaultAppsPage, Row, SettingsPanel};
use crate::ui::shell::{BAR_NAMESPACE, LAUNCHER_NAMESPACE, ShellApp, StartupRuntimes, backdrop};
use crate::ui::{bar, dock, emerge, osd, settings, system_menu, toast, tooltip};

#[gpui_kit::test]
fn test_app_command_error_ipc_failure_expires_and_keeps_diagnostics(cx: &mut TestAppContext) {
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
fn test_app_handle_update_startup_without_compositor_stays_fail_closed(cx: &mut TestAppContext) {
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
fn test_app_toggle_settings_open_close_and_apply_round_trip(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec & Check
        let opened = cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        assert_eq!(opened, "opened");
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_some());
            assert!(shell.settings_entity.is_some());
        });

        let panel = cx.read(|cx| shell.read(cx).settings_entity.clone());
        let panel = panel.ok_or("Should have the Settings panel")?;
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.appearance.high_contrast = true;
                panel.apply_pending_config(cx);
                assert_eq!(panel.status.as_deref(), Some("Applying..."));
            });
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        let accepted = loop {
            let result =
                cx.update(|cx| shell.update(cx, |shell, cx| shell.poll_shell_config_result(cx)));
            match result {
                Some(ConfigResult::Accepted(config)) => break config,
                Some(ConfigResult::Rejected(message)) => {
                    panic!("Settings were rejected: {message}")
                }
                None if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                None => panic!("the Settings worker did not return a result"),
            }
        };
        assert!(accepted.appearance.high_contrast);

        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.shell_config.appearance.high_contrast);
        });
        let saved = crate::services::shell_config::load_from_path(&config_path)?;
        assert!(saved.appearance.high_contrast);

        let closed = cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        assert_eq!(closed, "closed");
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_none());
            assert!(shell.settings_entity.is_none());
        });

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_tuning_knobs_apply_to_the_tokens_and_save(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-knobs");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        let panel = cx.read(|cx| shell.read(cx).settings_entity.clone());
        let panel = panel.ok_or("Should have the Settings panel")?;
        let before = cx.read(|cx| shell.read(cx).tokens().clone());

        // -- Exec
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.appearance.glass_opacity = Knob::Set(10);
                panel.appearance.frost_opacity = Knob::Set(97);
                panel.appearance.min_corner_radius = Knob::Set(9);
                panel.apply_pending_config(cx);
            });
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let result =
                cx.update(|cx| shell.update(cx, |shell, cx| shell.poll_shell_config_result(cx)));
            match result {
                Some(ConfigResult::Accepted(_)) => break,
                Some(ConfigResult::Rejected(message)) => {
                    return Err(format!("Settings were rejected: {message}").into());
                }
                None if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                None => return Err("the Settings worker did not return a result".into()),
            }
        }

        // -- Check
        cx.read(|cx| {
            let tokens = shell.read(cx).tokens();
            // A floor below what the text needs is raised; one above holds.
            assert_eq!(tokens.opacity.glass, before.opacity.glass);
            assert_eq!(tokens.opacity.frost.percent(), 97);
            assert_eq!(tokens.inset_radius(), 9.);
        });
        let saved = crate::services::shell_config::load_from_path(&config_path)?;
        assert_eq!(saved.appearance.glass_opacity, Knob::Set(10));
        assert_eq!(saved.appearance.frost_opacity, Knob::Set(97));
        assert_eq!(saved.appearance.min_corner_radius, Knob::Set(9));

        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_click_and_key_press_each_flip_a_toggle_and_the_setting_changes(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-toggle");
        let shell = create_shell(cx, &config_path)?;
        let (menu, panel) = open_settings(cx, &shell)?;
        let mut menu = gpui_kit::VisualTestContext::from_window(menu, cx);
        click_control(&mut menu, "page-appearance")?;
        let appearance =
            |cx: &mut gpui_kit::VisualTestContext| cx.read(|cx| panel.read(cx).appearance);

        // -- Exec & Check
        // A click flips the toggle under the pointer.
        assert!(!appearance(&mut menu).reduced_motion);
        click_control(&mut menu, "toggle-Reduced motion")?;
        assert!(appearance(&mut menu).reduced_motion);

        // Tab moves to the next toggle, and Space and Enter each flip it.
        press_key(&mut menu, "tab");
        assert!(!appearance(&mut menu).wallpaper_accent);
        press_key(&mut menu, "space");
        assert!(appearance(&mut menu).wallpaper_accent);
        press_key(&mut menu, "enter");
        assert!(!appearance(&mut menu).wallpaper_accent);
        // Shift+Tab goes back to the toggle the click left on.
        press_key(&mut menu, "shift-tab");
        press_key(&mut menu, "space");
        assert!(!appearance(&mut menu).reduced_motion);
        press_key(&mut menu, "space");
        assert!(appearance(&mut menu).reduced_motion);

        // Applying the page changes the setting the shell runs with.
        let accepted = apply_settings(&mut menu, &shell, &panel)?;
        assert!(accepted.appearance.reduced_motion);
        assert!(!accepted.appearance.wallpaper_accent);
        menu.read(|cx| assert!(shell.read(cx).tokens().preferences().reduced_motion));
        let saved = crate::services::shell_config::load_from_path(&config_path)?;
        assert!(saved.appearance.reduced_motion);

        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_choosing_a_segment_changes_the_setting(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-segment");
        let shell = create_shell(cx, &config_path)?;
        let (menu, panel) = open_settings(cx, &shell)?;
        let mut menu = gpui_kit::VisualTestContext::from_window(menu, cx);
        click_control(&mut menu, "page-shell")?;
        let clock = |cx: &mut gpui_kit::VisualTestContext| {
            cx.read(|cx| shell.read(cx).shell_config.shell.clock_format)
        };
        assert_eq!(clock(&mut menu), ClockFormat::TwentyFourHour);

        // -- Exec
        click_control(&mut menu, "clock-12")?;
        let accepted = apply_settings(&mut menu, &shell, &panel)?;

        // -- Check
        assert_eq!(accepted.shell.clock_format, ClockFormat::TwelveHour);
        assert_eq!(clock(&mut menu), ClockFormat::TwelveHour);

        // The keyboard chooses a segment too: Shift+Tab goes back to
        // 24-hour, and Space chooses it.
        press_key(&mut menu, "shift-tab");
        press_key(&mut menu, "space");
        let accepted = apply_settings(&mut menu, &shell, &panel)?;
        assert_eq!(accepted.shell.clock_format, ClockFormat::TwentyFourHour);

        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_selected_tab_and_focused_control_draw_different_signals(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-signals");
        let shell = create_shell(cx, &config_path)?;
        let tokens = cx.read(|cx| shell.read(cx).tokens().clone());

        // -- Exec
        let looks = |state| {
            [
                controls::ghost_style(state, &tokens),
                materials::resolve_style(state, MaterialType::Utility, &tokens),
            ]
        };
        let resting = looks(ControlState::Resting);
        let focused = looks(ControlState::Focused);
        let selected = looks(ControlState::Selected);

        // -- Check
        for ((resting, focused), selected) in resting.into_iter().zip(focused).zip(selected) {
            // Selection changes the fill, the border, and the ink.
            assert_ne!(selected.0, focused.0);
            assert_ne!(selected.1, focused.1);
            assert_ne!(selected.2, focused.2);
            // Keyboard focus leaves the border and the ink alone.
            assert_eq!(focused.1, resting.1);
            assert_eq!(focused.2, resting.2);
        }
        // Focus is a ring that stands off the control, in its own colour.
        let ring = tokens.focus;
        assert!(ring.width > 0. && ring.gap > 0.);
        assert_ne!(ring.ring, tokens.selection.border);
        // A toggle that is on is neither: it fills its track with the accent.
        let (on, off) = (
            controls::switch_style(true, &tokens),
            controls::switch_style(false, &tokens),
        );
        assert_ne!(on.track, off.track);
        assert_ne!(on.knob_offset, off.knob_offset);

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_system_menu_settings_and_information_share_menu_and_survive_reopening(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("external-popup-close");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| shell.update(cx, |_, cx| ShellApp::observe_popup_closes(cx)));

        // -- Exec & Check
        for _ in 0..2 {
            cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
            cx.update(|cx| -> Result<()> {
                let handle = shell
                    .read(cx)
                    .system_menu_window
                    .ok_or("Should open the system menu window")?;
                let menu = handle
                    .downcast::<system_menu::SystemMenu>()
                    .ok_or("Should hold the system menu")?;
                menu.update(cx, |menu, window, cx| menu.open_settings(window, cx))?;
                assert_eq!(shell.read(cx).system_menu_window, Some(handle));
                assert!(shell.read(cx).settings_entity.is_some());

                menu.update(cx, |menu, window, cx| {
                    menu.back_to_controls(window, cx);
                    menu.open_information(cx);
                    assert!(menu.showing_information());
                })?;
                assert_eq!(shell.read(cx).system_menu_window, Some(handle));
                assert!(shell.read(cx).settings_entity.is_none());

                handle.update(cx, |_, window, _| window.remove_window())?;
                Ok(())
            })?;
            cx.read(|cx| {
                let state = shell.read(cx);
                assert!(state.system_menu_window.is_none());
                assert!(state.settings_entity.is_none());
            });
        }
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_system_menu_pages_and_clipboard_history_stay_on_the_menu_surface(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("menu-pages");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.shell_config.shell.clipboard_history = true;
                shell.toggle_system_menu(None, cx);
            })
        });
        let handle = cx
            .read(|cx| shell.read(cx).system_menu_window)
            .ok_or("Should open the system menu window")?;
        let menu = handle
            .downcast::<system_menu::SystemMenu>()
            .ok_or("Should hold the system menu")?;
        let surfaces = cx.read(|cx| cx.windows().len());

        // -- Exec & Check
        cx.update(|cx| -> Result<()> {
            menu.update(cx, |menu, window, cx| menu.open_settings(window, cx))?;
            menu.update(cx, |menu, window, cx| {
                menu.back_to_controls(window, cx);
                menu.open_information(cx);
            })?;
            menu.update(cx, |menu, window, cx| {
                menu.back_to_controls(window, cx);
                menu.open_clipboard(window, cx);
                assert!(menu.showing_clipboard());
            })?;
            Ok(())
        })?;
        cx.run_until_parked();
        cx.read(|cx| {
            let state = shell.read(cx);
            assert_eq!(state.system_menu_window, Some(handle));
            assert!(state.clipboard_window.is_none());
            assert!(state.clipboard_window_request.is_none());
            assert_eq!(cx.windows().len(), surfaces);
        });

        // Escape on the Clipboard History page closes the menu that holds it.
        cx.simulate_keystrokes(handle, "escape");
        cx.read(|cx| -> Result<()> {
            assert!(menu.read(cx)?.retracting());
            assert!(shell.read(cx).clipboard_window.is_none());
            Ok(())
        })?;

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_clipboard_history_bar_window_retracts_on_escape(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("clipboard-window");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.shell_config.shell.clipboard_history = true;
                shell.toggle_clipboard_history(None, cx);
            })
        });
        let handle = cx
            .read(|cx| shell.read(cx).clipboard_window)
            .ok_or("Should open the clipboard history window")?;
        let window = handle
            .downcast::<ClipboardHistoryWindow>()
            .ok_or("Should hold the clipboard history window")?;

        // -- Exec
        cx.simulate_keystrokes(handle, "escape");

        // -- Check
        let retracting =
            cx.update(|cx| window.update(cx, |view, _, _| view.motion.retracting()))?;
        assert!(retracting);
        assert!(cx.read(|cx| shell.read(cx).clipboard_entity.is_some()));

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_emerge_finish_popup_removes_the_retracted_menu_after_its_last_frame(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("menu-close-after-frame");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
        cx.run_until_parked();
        let handle = cx
            .read(|cx| shell.read(cx).system_menu_window)
            .ok_or("Should open the system menu window")?;

        // -- Exec
        draw_retracted_menu(cx, &shell, handle)?;

        // -- Check
        // GPUI updates a window once more after it has drawn it, so the frame
        // that ends the close leaves the window in place.
        assert_eq!(
            cx.read(|cx| shell.read(cx).system_menu_window),
            Some(handle)
        );
        assert!(cx.read(|cx| cx.windows().contains(&handle)));
        // The removal runs once that frame is over.
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| shell.read(cx).system_menu_window), None);
        assert!(!cx.read(|cx| cx.windows().contains(&handle)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_emerge_finish_popup_menu_reopened_before_its_removal_stays_open(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("menu-reopen-before-removal");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
        cx.run_until_parked();
        let handle = cx
            .read(|cx| shell.read(cx).system_menu_window)
            .ok_or("Should open the system menu window")?;
        let menu = handle
            .downcast::<system_menu::SystemMenu>()
            .ok_or("Should hold the system menu")?;
        draw_retracted_menu(cx, &shell, handle)?;

        // -- Exec
        // The bar's button toggles the menu before the pending removal runs.
        cx.update(|cx| shell.update(cx, |shell, cx| shell.retract_system_menu(true, cx)));
        cx.run_until_parked();

        // -- Check
        assert_eq!(
            cx.read(|cx| shell.read(cx).system_menu_window),
            Some(handle)
        );
        assert!(cx.read(|cx| cx.windows().contains(&handle)));
        assert!(!cx.read(|cx| menu.read(cx).map(|menu| menu.retracting()))?);
        // The next close still removes it.
        draw_retracted_menu(cx, &shell, handle)?;
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| shell.read(cx).system_menu_window), None);
        assert!(!cx.read(|cx| cx.windows().contains(&handle)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_diagnostics_report_brightness_for_correct_output(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        use crate::services::diagnostics::Availability;

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let shell = create_shell(cx, &scenario_path("output-brightness"))?;

        // -- Exec & Check
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.availability.connected(1);
                shell.availability.snapshot_received(1);
                shell.output_router.add_monitor("eDP-1");
                shell.output_router.add_monitor("HDMI-A-1");
                shell.display_brightness.insert(
                    "eDP-1".into(),
                    Ok(crate::services::display_brightness::Reading {
                        percent: 42,
                        software: false,
                    }),
                );
                shell
                    .display_brightness
                    .insert("HDMI-A-1".into(), Err("DDC read failed".into()));
                let report = shell.diagnostics_report();
                assert!(
                    report
                        .features
                        .iter()
                        .any(|feature| feature.name == "Brightness · eDP-1"
                            && feature.availability == Availability::Ready
                            && feature.detail == "42%")
                );
                assert!(
                    report
                        .features
                        .iter()
                        .any(|feature| feature.name == "Brightness · HDMI-A-1"
                            && feature.availability == Availability::Unavailable
                            && feature.detail == "DDC read failed")
                );
            })
        });

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_dispatch_command_request_cli_ping_and_settings_through_local_socket(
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
fn test_app_toggle_system_menu_notification_history_survives_close_and_reopen(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("notifications");
        let shell = create_shell(cx, &config_path)?;
        let id = NotificationId::new("scenario-app", 1);

        cx.update(|cx| -> Result<()> {
            shell.update(cx, |shell, _cx| -> Result<()> {
                let mut coordinator = shell
                    .notification_coordinator
                    .lock()
                    .map_err(|err| err.to_string())?;
                coordinator.receive_confirmed(
                    id.clone(),
                    Notification::new(
                        id.clone(),
                        "Scenario App",
                        "Build finished",
                        "The offline scenario completed.",
                    ),
                );
                Ok(())
            })?;
            assert_eq!(shell.read(cx).notification_unread_count(), 1);
            Ok(())
        })?;

        // -- Exec & Check
        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_some());
        });

        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_none());
            assert_eq!(shell.notification_unread_count(), 1);
        });

        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_some());
            assert_eq!(shell.notification_unread_count(), 1);
        });

        cx.update(|cx| -> Result<()> {
            shell.update(cx, |shell, _cx| -> Result<()> {
                let mut coordinator = shell
                    .notification_coordinator
                    .lock()
                    .map_err(|err| err.to_string())?;
                coordinator.state_mut().mark_all_read();
                assert!(coordinator.state_mut().close(
                    &id,
                    crate::services::notification_state::CloseReason::DismissedByUser
                ));
                Ok(())
            })?;
            assert_eq!(shell.read(cx).notification_unread_count(), 0);
            Ok(())
        })?;

        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_activate_notification_toast_click_focuses_the_matched_sender(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("toast-matched");
        let shell = create_shell(cx, &config_path)?;
        let queue = connect_with_windows(
            cx,
            &shell,
            &[("0x1", "org.test.Editor"), ("0x2", "org.test.Other")],
        );
        let id = NotificationId::new("Editor", 1);
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(id.clone(), "Editor", "Saved", "notes.txt")
                .with_desktop_entry("org.test.Editor.desktop"),
        )?;

        // -- Exec
        click_toast_body(cx, toast)?;

        // -- Check
        assert_eq!(queue.take_window_activations(), ["0x1"]);
        assert_toast_hidden_and_history_kept(cx, &shell, &id)?;

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_activate_notification_toast_click_hides_an_unmatched_toast(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("toast-unmatched");
        let shell = create_shell(cx, &config_path)?;
        let queue = connect_with_windows(cx, &shell, &[("0x1", "org.test.Editor")]);
        let id = NotificationId::new("Mailer", 1);
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(id.clone(), "Mailer", "New mail", "")
                .with_desktop_entry("org.test.Mailer"),
        )?;

        // -- Exec
        click_toast_body(cx, toast)?;

        // -- Check
        assert!(queue.take_window_activations().is_empty());
        assert_toast_hidden_and_history_kept(cx, &shell, &id)?;

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_stale_child_window_request_is_cancelled(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("stale-window");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec
        let (first, second) = cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                let first = shell.toggle_settings(cx);
                let second = shell.toggle_settings(cx);
                (first, second)
            })
        });

        // -- Check
        assert_eq!(first, "opened");
        assert_eq!(second, "closed");
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_none());
            assert!(shell.settings_entity.is_none());
            assert!(shell.system_menu_request.is_none());
        });

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_dispatch_command_request_child_windows_open_and_close_without_nested_reads(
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
fn test_app_toggle_settings_teardown_closes_windows_and_releases_command_socket(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("teardown");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec & Check
        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_some());
            assert!(shell.settings_entity.is_some());
        });

        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        cx.update(|cx| {
            let shell = shell.read(cx);
            assert!(shell.system_menu_window.is_none());
            assert!(shell.settings_entity.is_none());
        });

        let socket_dir =
            std::env::temp_dir().join(format!("rshell-scenario-teardown-{}", std::process::id()));
        let socket_path = socket_dir.join("rshell.sock");
        let (_dispatch_tx, _dispatch_rx) = mpsc::channel::<(String, mpsc::Sender<String>)>();
        let server = CommandServer::bind_at(socket_path.clone())?;
        assert!(socket_path.exists());
        drop(server);
        assert!(!socket_path.exists());

        let _ = std::fs::remove_dir_all(socket_dir);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_show_wallpaper_result_failed_apply_keeps_shown_image(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        use crate::services::diagnostics::Availability;
        use crate::services::wallpaper_runtime::ApplyResult;

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("wallpaper-failure");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        image::RgbImage::from_pixel(3, 2, image::Rgb([200, 40, 40])).save(&image_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.apply_wallpaper_static(image_path.to_string_lossy().into_owned())
            })
        });
        let accepted = wait_for_wallpaper_result(cx, &shell)?;
        assert!(matches!(accepted, ApplyResult::Success { .. }));
        cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(accepted, cx)));
        let shown = cx.read(|cx| {
            let shell = shell.read(cx);
            shell
                .background_image
                .as_ref()
                .map(|image| image.render_image.id)
        });
        let shown = shown.ok_or("Should show the accepted wallpaper")?;

        // -- Exec
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.apply_wallpaper_static("/nonexistent/rshell-wallpaper.png".to_owned())
            })
        });
        let failed = wait_for_wallpaper_result(cx, &shell)?;
        assert!(matches!(failed, ApplyResult::Failure(_)));
        cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(failed, cx)));

        // -- Check
        let (image, report) = cx.read(|cx| {
            let shell = shell.read(cx);
            let image = shell
                .background_image
                .as_ref()
                .map(|image| (image.render_image.id, image.width, image.height));
            (image, shell.diagnostics_report())
        });
        let (image_id, width, height) = image.ok_or("Should keep showing a wallpaper")?;
        assert_eq!(image_id, shown);
        assert_eq!((width, height), (3, 2));
        let wallpaper = report
            .features
            .iter()
            .find(|feature| feature.name == "Wallpaper")
            .ok_or("Should report the wallpaper")?;
        assert_eq!(wallpaper.availability, Availability::Ready);
        assert!(wallpaper.detail.starts_with("Image loaded"));
        assert!(
            report
                .failures
                .iter()
                .any(|failure| failure.action == "Apply wallpaper")
        );

        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[test]
fn test_app_wallpaper_overscan_enlarged_image_gets_room_for_its_blended_edges() -> Result<()> {
    use crate::services::wallpaper::WallpaperFit;

    // -- Setup & Fixtures
    let output = size(px(1280.), px(720.));
    // The fixture of the verification harness.
    let fixture = size(px(64.), px(64.));
    let overscan =
        |fit, output, image| wallpaper_overscan(wallpaper_size(fit, output, image), image);

    // -- Exec & Check
    // Fill draws an image pixel 20 px wide and 11.25 px tall. Half of that,
    // rounded up, and one pixel more is 11 px and 7 px on each side.
    assert_eq!(
        overscan(WallpaperFit::Fill, output, fixture),
        size(px(22.), px(14.))
    );
    // Fit and Cover enlarge both axes alike.
    assert_eq!(
        overscan(WallpaperFit::Fit, output, fixture),
        size(px(14.), px(14.))
    );
    assert_eq!(
        overscan(WallpaperFit::Cover, output, fixture),
        size(px(22.), px(22.))
    );
    // A 1080p image on a 4K output is drawn 2 px for each of its pixels.
    assert_eq!(
        overscan(
            WallpaperFit::Fill,
            size(px(3840.), px(2160.)),
            size(px(1920.), px(1080.))
        ),
        size(px(4.), px(4.))
    );
    // Only the axis that enlarges the image gets room.
    assert_eq!(
        overscan(WallpaperFit::Fill, output, size(px(1280.), px(360.))),
        size(px(0.), px(4.))
    );

    Ok(())
}

#[test]
fn test_app_wallpaper_overscan_image_drawn_at_its_size_or_smaller_gets_none() -> Result<()> {
    use crate::services::wallpaper::WallpaperFit;

    // -- Setup & Fixtures
    let output = size(px(1280.), px(720.));
    let none = size(px(0.), px(0.));
    let fits = [
        WallpaperFit::Fill,
        WallpaperFit::Fit,
        WallpaperFit::Cover,
        WallpaperFit::Center,
    ];

    // -- Exec & Check
    for image in [output, size(px(2560.), px(1440.))] {
        for fit in fits {
            let fitted = wallpaper_size(fit, output, image);
            assert_eq!(wallpaper_overscan(fitted, image), none, "{fit:?}");
        }
    }
    // Center draws a small image at its own size.
    let fixture = size(px(64.), px(64.));
    let centered = wallpaper_size(WallpaperFit::Center, output, fixture);
    assert_eq!(wallpaper_overscan(centered, fixture), none);
    // An image without pixels has no edge to hide.
    assert_eq!(wallpaper_overscan(output, none), none);

    Ok(())
}

#[gpui_kit::test]
fn test_app_poll_volume_results_without_audio_server_is_unavailable_and_keeps_wpctl_out_of_bar(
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
fn test_app_adjust_volume_failed_change_is_reported_without_wpctl_output(cx: &mut TestAppContext) {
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
fn test_app_diagnostics_report_failed_worker_start_is_unavailable_with_reason(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        use crate::services::diagnostics::{Availability, Worker};

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("worker-start-failed");
        let shell = create_shell(cx, &config_path)?;
        // Each worker with the Diagnostics row of the feature it serves.
        let workers = [
            (Worker::Notifications, "Notifications"),
            (Worker::Tray, "System tray"),
            (Worker::Launcher, "Application launcher"),
            (Worker::Media, "Media playback"),
            (Worker::Volume, "Volume"),
            (Worker::Backlight, "Screen brightness"),
            (Worker::Battery, "Battery"),
            (Worker::Sensors, "Sensors"),
            (Worker::Network, "Network"),
        ];
        let healthy = cx.read(|cx| shell.read(cx).diagnostics_report());
        assert!(
            !healthy
                .features
                .iter()
                .any(|row| row.availability == Availability::Unavailable
                    && row.detail.contains("could not start")),
            "{:?}",
            healthy.features
        );

        // -- Exec
        // Startup passes every spawn result through `record_start`. This is
        // the error a spawn returns when the OS refuses the thread.
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                for (worker, _) in workers {
                    let refused = std::io::Error::other("the OS refused a thread");
                    let started = shell
                        .failure_history
                        .record_start::<()>(worker, Err(refused.into()));
                    assert_eq!(started, None);
                }
            })
        });

        // -- Check
        let report = cx.read(|cx| shell.read(cx).diagnostics_report());
        let dishonest: Vec<_> = workers
            .iter()
            .map(|(_, feature)| {
                let row = report.features.iter().find(|row| row.name == *feature);
                (feature, row)
            })
            .filter(|(_, row)| {
                !row.is_some_and(|row| {
                    row.availability == Availability::Unavailable
                        && row
                            .detail
                            .ends_with("could not start: the OS refused a thread")
                })
            })
            .collect();
        assert!(dishonest.is_empty(), "{dishonest:#?}");
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_osd_failed_volume_change_shows_sentence_in_pill_and_keeps_bar_layout(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-volume-failed");
        let shell = create_shell(cx, &config_path)?;
        let bar = open_bar(cx, &shell)?;
        start_volume_worker(
            cx,
            &shell,
            FakeWpctl {
                failing: &["set-volume"],
            },
        )?;
        let volume = |shell: &ShellApp| shell.device_state().volumes().next().map(|v| v.volume);
        poll_volume_until(cx, &shell, |shell| volume(shell) == Some(50))?;
        let layout_before = bar_layout(cx, bar)?;
        assert_eq!(cx.read(|cx| shell.read(cx).osd.window()), None);

        // -- Exec
        cx.update(|cx| shell.update(cx, |shell, _| shell.adjust_volume(5)));
        poll_volume_until(cx, &shell, |shell| shell.osd.notice().is_some())?;
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Check
        let drawn = osd::drawn(pill, cx)?;
        assert_eq!(drawn.text, "Couldn't change the volume");
        assert!(drawn.failure, "a failure is drawn in the danger tone");
        assert!(!shows_wpctl_stderr(&drawn.text), "{:?}", drawn.text);
        assert_eq!(bar_layout(cx, bar)?, layout_before);
        // The raw error is in Diagnostics, where the pill's sentence is not.
        let report = cx.read(|cx| shell.read(cx).diagnostics_report());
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
fn test_app_osd_new_notice_replaces_the_old_one_in_the_same_pill(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-replace");
        let shell = create_shell(cx, &config_path)?;
        let bar = open_bar(cx, &shell)?;
        let layout_before = bar_layout(cx, bar)?;

        // -- Exec & Check
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;
        let first = osd::drawn(pill, cx)?;
        assert_eq!(first.text, "Clipboard history cleared");
        assert!(!first.failure);
        assert_eq!(bar_layout(cx, bar)?, layout_before);

        // No compositor is connected, so the layout switch fails.
        cx.update(|cx| shell.update(cx, |shell, _| shell.next_keyboard_layout()));
        let replaced = sync_osd(cx, &shell)?;
        assert_eq!(
            replaced,
            Some(pill),
            "the same surface shows the new notice"
        );
        let second = osd::drawn(pill, cx)?;
        assert_eq!(second.text, "Couldn't switch the keyboard layout");
        assert!(second.failure);
        assert_eq!(bar_layout(cx, bar)?, layout_before);
        // The reason is in Diagnostics, not in the pill.
        let report = cx.read(|cx| shell.read(cx).diagnostics_report());
        let failure = report.failures.first().ok_or("Should record the failure")?;
        assert_eq!(failure.action, "Switch keyboard layout");
        assert_eq!(
            failure.message.to_string(),
            "Keyboard layout requires a Hyprland connection"
        );
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_osd_pill_expires_and_closes_its_surface(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-expire");
        let shell = create_shell(cx, &config_path)?;
        let bar = open_bar(cx, &shell)?;
        let layout_before = bar_layout(cx, bar)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;
        let slide = osd::drawn(pill, cx)?.duration;

        // -- Exec
        // The notice lasts as long as an OSD message always has.
        let deadline = cx
            .read(|cx| shell.read(cx).osd.deadline())
            .ok_or("Should have a deadline")?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.sync_osd(deadline, cx)));
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| shell.read(cx).osd.notice().cloned()), None);
        // The pill slides back behind the bar before its surface closes.
        std::thread::sleep(slide + Duration::from_millis(40));
        cx.update(|cx| shell.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();

        // -- Check
        assert_eq!(cx.read(|cx| shell.read(cx).osd.window()), None);
        assert_eq!(bar_layout(cx, bar)?, layout_before);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_osd_pill_surface_closes_after_the_frame_that_ends_its_slide(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-close-after-frame");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;
        let slide = osd::drawn(pill, cx)?.duration;
        let deadline = cx
            .read(|cx| shell.read(cx).osd.deadline())
            .ok_or("Should have a deadline")?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.sync_osd(deadline, cx)));
        cx.run_until_parked();

        // -- Exec
        // The pill has slid away, and its window draws the frame that says so.
        std::thread::sleep(slide + Duration::from_millis(40));
        cx.update(|cx| pill.update(cx, |_, window, _| window.refresh()))?;

        // -- Check
        // GPUI updates a window once more after it has drawn it, so that
        // frame leaves the surface in place.
        assert_eq!(cx.read(|cx| shell.read(cx).osd.window()), Some(pill));
        assert!(cx.read(|cx| cx.windows().contains(&pill)));
        // The surface closes once that frame is over.
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| shell.read(cx).osd.window()), None);
        assert!(!cx.read(|cx| cx.windows().contains(&pill)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_osd_pill_reduced_motion_crossfades_instead_of_sliding(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-reduced-motion");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Exec & Check
        // By default the pill is halfway out from behind the bar, fully drawn.
        let sliding = osd::drawn(pill, cx)?;
        assert!(sliding.halfway_offset < 0., "{}", sliding.halfway_offset);
        assert_eq!(sliding.halfway_opacity, 1.);

        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                let mut preferences = shell.tokens.preferences();
                preferences.reduced_motion = true;
                shell.tokens.set_preferences(preferences);
                cx.notify();
            })
        });
        cx.run_until_parked();
        let crossfading = osd::drawn(pill, cx)?;
        assert_eq!(crossfading.halfway_offset, 0., "the pill stays in place");
        assert_eq!(crossfading.halfway_opacity, 0.5);
        assert_eq!(crossfading.duration, Duration::from_millis(120));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_osd_pill_frost_rises_only_as_far_as_what_is_behind_it_needs(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-backdrop");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        let assumed = cx.read(|cx| shell.read(cx).tokens().opacity.frost);
        // The pill's surface starts at the bar's bottom edge.
        let pill = [(osd::NAMESPACE, Area::new(490, 36, 300, 56))];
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
        let colour = |[red, green, blue]: [u8; 3]| crate::theme::Color::from_rgb(red, green, blue);
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Exec & Check
        // Until the compositor reports the pill, it is drawn for the worst case.
        let unreported = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert_eq!(unreported.opacity.frost, assumed);
        // With the blur off, only the wallpaper is behind the pill.
        report_layers(cx, &shell, &[], &pill, Blur::Off);
        let over_light = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert!(over_light.opacity.frost < assumed);
        // The live blur mixes the bar above the pill into what is behind it.
        report_layers(cx, &shell, &[], &pill, blur(false));
        let under_bar = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert_eq!(under_bar.opacity.frost, assumed);
        // An xray blur mixes in only the wallpaper.
        report_layers(cx, &shell, &[], &pill, blur(true));
        let xray = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert_eq!(xray.opacity.frost, over_light.opacity.frost);
        show_wallpaper(cx, &shell, &image_path, DARK_WALLPAPER)?;
        let over_dark = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert!(over_light.opacity.frost < over_dark.opacity.frost);
        // A message's ink and a failure's danger ink read in every case.
        for (tokens, behind) in [
            (&over_light, colour(LIGHT_WALLPAPER)),
            (&over_dark, colour(DARK_WALLPAPER)),
            (&under_bar, crate::theme::Color::black()),
            (&under_bar, crate::theme::Color::white()),
        ] {
            let frost = tokens.frost.background.over(behind);
            for ink in [tokens.colors.ink, tokens.colors.danger] {
                assert_eq!(ink.alpha, 255);
                assert!(ink.contrast_ratio(frost) >= crate::theme::MIN_TEXT_CONTRAST);
            }
        }
        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_emerge_panel_configured_larger_shrinks_surface_to_panel(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let panel = size(px(520.), px(440.));
        let window = cx.update(|cx| -> Result<_> {
            let mut options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    gpui_kit::point(px(240.), px(160.)),
                    panel,
                ))),
                ..Default::default()
            };
            let display = cx.primary_display().ok_or("Should have a test display")?;
            let motion = emerge::Emerge::centered(
                &mut options,
                &*display,
                size(px(1280.), px(720.)),
                &Tokens::default(),
            )
            .without_blur();
            let window = cx.open_window(options, |_, cx| {
                cx.new(|_| EmptyPanel {
                    motion,
                    tokens: Tokens::default(),
                })
            })?;
            Ok(AnyWindowHandle::from(window))
        })?;
        // The surface is the panel with room for its shadow: 32 px at each
        // side, 20 px above, and 44 px below.
        let surface = size(px(584.), px(504.));
        let surface_size =
            |cx: &mut TestAppContext| cx.update_window(window, |_, window, _| window.bounds().size);
        assert_eq!(surface_size(cx)?, surface);

        // -- Exec
        // Hyprland configures a layer with the output's whole usable area
        // when another layer maps before this one's first commit arrives.
        cx.simulate_window_resize(window, size(px(1280.), px(684.)));
        cx.run_until_parked();

        // -- Check
        assert_eq!(surface_size(cx)?, surface);
        let region = cx.update_window(window, |view, _, cx| -> Result<_> {
            let panel = view
                .downcast::<EmptyPanel>()
                .map_err(|_| "Should hold the empty panel")?;
            Ok(panel.read(cx).motion.input_region())
        })??;
        assert_eq!(
            region,
            Some(Bounds::new(gpui_kit::point(px(32.), px(20.)), panel))
        );

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_system_menu_from_the_bar_is_a_card_with_a_nub_on_a_surface_with_shadow_room(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("menu-depth");
        let shell = create_shell(cx, &config_path)?;
        connect_with_windows(cx, &shell, &[]);
        // A control toward the right end of a bar on the 1920 px test output.
        let button = Bounds::new(gpui_kit::point(px(1500.), px(4.)), size(px(32.), px(28.)));
        let bar = cx.update(|cx| -> Result<_> {
            let bar = cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| BlankPane))?;
            Ok(AnyWindowHandle::from(bar))
        })?;

        // -- Exec
        cx.update_window(bar, |_, window, cx| -> Result<()> {
            let anchor = emerge::OverlayAnchor::new(button, window, cx, shell.read(cx))
                .ok_or("Should anchor to the test display")?;
            shell.update(cx, |shell, cx| shell.toggle_system_menu(Some(anchor), cx));
            Ok(())
        })??;
        cx.run_until_parked();
        let handle = cx
            .read(|cx| shell.read(cx).system_menu_window)
            .ok_or("Should open the system menu window")?;
        let menu = handle
            .downcast::<system_menu::SystemMenu>()
            .ok_or("Should hold the system menu")?;
        let surfaces = cx.read(|cx| cx.windows().len());
        let measure = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                menu.update(cx, |menu, window, _| {
                    let motion = emerge::EmergeView::motion(menu);
                    let card = motion.content_size(window.viewport_size());
                    let tip = motion
                        .input_region()
                        .and_then(|card| motion.shape(card, &Tokens::default()).nub_tip());
                    (window.bounds(), card, motion.input_region(), tip)
                })
            })
        };

        // -- Check
        // The card is the menu's 384 px. The surface adds 32 px at each side
        // and 44 px below for the shadow, and above it the 16 px gutter that
        // ends at the bar control's edge.
        let (surface, card, region, tip) = measure(cx)?;
        assert_eq!(card.width, px(384.));
        assert_eq!(surface.size, size(px(448.), card.height + px(60.)));
        assert_eq!(surface.top(), button.bottom());
        // Only the card takes input.
        assert_eq!(
            region,
            Some(Bounds::new(gpui_kit::point(px(32.), px(16.)), card))
        );
        // The nub's tip is under the control's centre.
        let tip = tip.ok_or("Should carry a nub")?;
        assert_eq!(surface.left() + px(tip), button.center().x);

        // A page opens on the same surface, which keeps its size.
        cx.update(|cx| menu.update(cx, |menu, window, cx| menu.open_settings(window, cx)))?;
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| cx.windows().len()), surfaces);
        assert_eq!(measure(cx)?, (surface, card, region, Some(tip)));

        // A press on the card keeps the menu open. A press in the room for
        // the shadow closes it, as a press outside the surface does.
        let mut menu_cx = gpui_kit::VisualTestContext::from_window(handle, cx);
        menu_cx.simulate_click(
            gpui_kit::point(px(32. + 6.), px(16. + 6.)),
            gpui_kit::Modifiers::default(),
        );
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| shell.read(cx).system_menu_window),
            Some(handle)
        );
        let mut menu_cx = gpui_kit::VisualTestContext::from_window(handle, cx);
        menu_cx.simulate_mouse_down(
            gpui_kit::point(px(10.), surface.size.height - px(10.)),
            MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| shell.read(cx).system_menu_window), None);

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_sync_notification_toast_card_keeps_its_size_on_a_surface_with_shadow_room(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("toast-depth");
        let shell = create_shell(cx, &config_path)?;
        connect_with_windows(cx, &shell, &[]);

        // -- Exec
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(NotificationId::new("Editor", 1), "Editor", "Saved", ""),
        )?;

        // -- Check
        let (surface, card) = cx.update_window(toast, |view, window, cx| -> Result<_> {
            let view = view
                .downcast::<toast::ToastView>()
                .map_err(|_| "Should hold the toast")?;
            Ok((window.bounds(), view.read(cx).card()))
        })??;
        // The card is still 352 by 132, 12 px from the right edge of the
        // 1920 px output and 8 px under the bar. Its surface adds 32 px on
        // the left, the 12 px to the output's edge on the right, 20 px
        // above, and 44 px below, and takes input only on the card.
        assert_eq!(
            card,
            Some(Bounds::new(
                gpui_kit::point(px(32.), px(20.)),
                size(px(352.), px(132.))
            ))
        );
        assert_eq!(
            surface,
            Bounds::new(
                gpui_kit::point(px(1920. - 12. - 352. - 32.), px(bar::BAR_HEIGHT + 8. - 20.)),
                size(px(396.), px(196.))
            )
        );

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_render_bar_hides_under_workspace_drag_pane_until_it_closes(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("drag-bar");
        let shell = create_shell(cx, &config_path)?;
        let (bar, pane) = cx.update(|cx| -> Result<_> {
            let root = shell.clone();
            let bar = cx.open_window(WindowOptions::default(), move |_, _| root)?;
            let pane = cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| BlankPane))?;
            Ok((AnyWindowHandle::from(bar), AnyWindowHandle::from(pane)))
        })?;
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.bar_window = Some(bar);
                cx.notify();
            })
        });
        cx.run_until_parked();
        let hidden_bar = |cx: &mut TestAppContext| cx.update(|cx| shell.read(cx).drag_hidden_bar);
        assert_eq!(hidden_bar(cx), None);

        // -- Exec & Check
        // The pane opens over the bar, as `defer_window_open` reports it.
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace_drag.set_window(pane);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(hidden_bar(cx), Some(bar), "the pane covers the bar");

        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_workspace_drag(cx)));
        cx.run_until_parked();
        assert_eq!(hidden_bar(cx), None, "the bar returns when the pane closes");
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_open_default_apps_lists_five_categories_with_current_defaults(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("default-apps-list");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec
        let (page, worker) = open_default_apps(cx, &shell, desktop_defaults())?;
        let checking = cx.read(|cx| page.read(cx).rows(cx));
        let rows = answered_default_app_rows(cx, &page, &worker)?;

        // -- Check
        assert!(checking.iter().all(|row| row.value == "Checking…"));
        let shown = rows
            .iter()
            .map(|row| (row.category.label(), row.value.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            [
                ("PDF viewer", "old.desktop"),
                ("Web browser", "browser.desktop"),
                ("Email links", "mail.desktop"),
                ("File manager", "files.desktop"),
                ("Plain text editor", "No default"),
            ]
        );
        let choices = default_app_row(&rows, Category::Pdf)?
            .choices
            .iter()
            .map(|choice| (choice.name.as_str(), choice.selected))
            .collect::<Vec<_>>();
        assert_eq!(choices, [("old.desktop", true), ("papers.desktop", false)]);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_choose_default_app_sends_change_and_shows_confirmed_default(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("default-apps-change");
        let shell = create_shell(cx, &config_path)?;
        let backend = desktop_defaults();
        let (page, worker) = open_default_apps(cx, &shell, backend.clone())?;
        answered_default_app_rows(cx, &page, &worker)?;

        // -- Exec
        cx.update(|cx| {
            page.update(cx, |page, cx| {
                page.toggle_choices(Category::Pdf, cx);
                page.choose(Category::Pdf, "papers.desktop".to_owned(), cx);
            })
        });
        let changing = cx.read(|cx| page.read(cx).rows(cx));
        let rows = answered_default_app_rows(cx, &page, &worker)?;

        // -- Check
        let changing = default_app_row(&changing, Category::Pdf)?;
        assert_eq!(changing.value, "Changing…");
        assert!(!changing.enabled);
        assert_eq!(
            backend.changes(),
            [("application/pdf".to_owned(), "papers.desktop".to_owned())]
        );
        let row = default_app_row(&rows, Category::Pdf)?;
        assert_eq!(row.value, "papers.desktop");
        assert_eq!(row.note, None);
        let selected = row.choices.iter().find(|choice| choice.selected);
        assert_eq!(
            selected.map(|choice| choice.id.as_str()),
            Some("papers.desktop")
        );
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_choose_default_app_failed_change_shows_failure_and_keeps_old_default(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("default-apps-change-failed");
        let shell = create_shell(cx, &config_path)?;
        let backend = desktop_defaults().with_failing_changes();
        let (page, worker) = open_default_apps(cx, &shell, backend.clone())?;
        answered_default_app_rows(cx, &page, &worker)?;

        // -- Exec
        cx.update(|cx| {
            page.update(cx, |page, cx| {
                page.choose(Category::Pdf, "papers.desktop".to_owned(), cx);
            })
        });
        let rows = answered_default_app_rows(cx, &page, &worker)?;

        // -- Check
        assert_eq!(backend.changes().len(), 1);
        let row = default_app_row(&rows, Category::Pdf)?;
        assert_eq!(row.value, "old.desktop");
        let note = row.note.as_deref().ok_or("Should show the failed change")?;
        assert_eq!(note, "GIO could not change the default application");
        assert!(!note.contains(GIO_STDERR), "{note:?}");
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_open_default_apps_missing_gio_is_unavailable_without_command_output(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("default-apps-missing-gio");
        let shell = create_shell(cx, &config_path)?;
        let backend = desktop_defaults().with_missing_tool();

        // -- Exec
        let (page, worker) = open_default_apps(cx, &shell, backend)?;
        let rows = answered_default_app_rows(cx, &page, &worker)?;

        // -- Check
        for row in &rows {
            assert_eq!(row.value, "Unavailable", "{row:?}");
            assert!(!row.enabled, "{row:?}");
            assert_eq!(
                row.note.as_deref(),
                Some("The gio tool from GLib is not installed")
            );
        }
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_open_default_apps_offline_shell_starts_no_worker_and_is_unavailable(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("default-apps-offline");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec
        // No worker is connected, so only the page itself could start GIO.
        let panel = open_settings_panel(cx, &shell)?;
        let page = cx.read(|cx| panel.read(cx).default_apps.clone());
        cx.update(|cx| panel.update(cx, |panel, cx| panel.open_default_apps(cx)));
        cx.update(|cx| {
            page.update(cx, |page, cx| {
                page.choose(Category::Pdf, "papers.desktop".to_owned(), cx);
            })
        });
        cx.run_until_parked();

        // -- Check
        let rows = cx.read(|cx| page.read(cx).rows(cx));
        assert_eq!(rows.len(), Category::ALL.len());
        for row in &rows {
            assert_eq!(row.value, "Unavailable", "{row:?}");
            assert!(!row.enabled, "{row:?}");
            assert!(row.choices.is_empty(), "{row:?}");
        }
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_browse_sends_one_request_and_the_chosen_folder_fills_the_field(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-browse");
        let shell = create_shell(cx, &config_path)?;
        let (menu, panel) = open_settings(cx, &shell)?;
        let mut menu = gpui_kit::VisualTestContext::from_window(menu, cx);
        let portal = file_chooser::fake::FakeBackend::default().with_reply(
            file_chooser::RESPONSE_CHOSEN,
            &["file:///srv/wall%20papers"],
        );
        let worker = connect_folder_chooser(&mut menu, &panel, portal.clone());
        let folder = |cx: &mut gpui_kit::VisualTestContext| {
            cx.read(|cx| panel.read(cx).slideshow_folder(cx))
        };
        assert_eq!(folder(&mut menu), "");
        scroll_to_control(&mut menu, "browse-slideshow")?;

        // -- Exec
        // The chooser is open after the first click, so the second one asks
        // for no second chooser.
        click_control(&mut menu, "browse-slideshow")?;
        click_control(&mut menu, "browse-slideshow")?;
        worker.answer_requests()?;
        menu.run_until_parked();

        // -- Check
        assert_eq!(portal.titles(), ["Select slideshow folder"]);
        assert_eq!(folder(&mut menu), "/srv/wall papers");
        assert_eq!(sync_osd(&mut menu, &shell)?, None);

        // -- Exec & Check
        // A cancelled chooser keeps the folder, and Browse asks again.
        let portal = portal.with_reply(file_chooser::RESPONSE_CANCELLED, &[]);
        click_control(&mut menu, "browse-slideshow")?;
        worker.answer_requests()?;
        menu.run_until_parked();
        assert_eq!(portal.titles().len(), 2);
        assert_eq!(folder(&mut menu), "/srv/wall papers");
        assert_eq!(sync_osd(&mut menu, &shell)?, None);

        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_browse_without_a_portal_tells_the_person_to_type_the_path(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-browse-failed");
        let shell = create_shell(cx, &config_path)?;
        let (menu, panel) = open_settings(cx, &shell)?;
        let mut menu = gpui_kit::VisualTestContext::from_window(menu, cx);
        let portal =
            file_chooser::fake::FakeBackend::default().with_failure(file_chooser::fake::NO_PORTAL);
        let worker = connect_folder_chooser(&mut menu, &panel, portal.clone());
        scroll_to_control(&mut menu, "browse-slideshow")?;

        // -- Exec
        click_control(&mut menu, "browse-slideshow")?;
        worker.answer_requests()?;
        menu.run_until_parked();
        let pill = sync_osd(&mut menu, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Check
        let drawn = osd::drawn(pill, &mut menu)?;
        assert_eq!(
            drawn.text,
            "Couldn't open the folder chooser, so type the path instead"
        );
        assert!(drawn.failure, "a failure is drawn in the danger tone");
        // The raw error is in Diagnostics, once, and nothing else changed.
        let failures = menu.read(|cx| shell.read(cx).diagnostics_report().failures);
        let raw: Vec<_> = failures
            .iter()
            .filter(|failure| failure.message.to_string() == file_chooser::fake::NO_PORTAL)
            .collect();
        assert_eq!(raw.len(), 1, "{failures:?}");
        assert_eq!(raw[0].action, "Choose a folder");
        menu.read(|cx| {
            assert_eq!(panel.read(cx).slideshow_folder(cx), "");
            assert!(shell.read(cx).settings_entity.is_some());
            assert!(shell.read(cx).system_menu_window.is_some());
        });

        // -- Exec & Check
        // Browse still asks the next time it is clicked.
        click_control(&mut menu, "browse-slideshow")?;
        worker.answer_requests()?;
        assert_eq!(portal.titles().len(), 2);

        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_browse_offline_shell_starts_no_worker_and_shows_the_sentence(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-browse-offline");
        let shell = create_shell(cx, &config_path)?;
        let (menu, panel) = open_settings(cx, &shell)?;
        let mut menu = gpui_kit::VisualTestContext::from_window(menu, cx);
        scroll_to_control(&mut menu, "browse-slideshow")?;

        // -- Exec
        // No worker is connected, so only the panel itself could reach a
        // session bus.
        click_control(&mut menu, "browse-slideshow")?;
        let pill = sync_osd(&mut menu, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Check
        assert_eq!(
            osd::drawn(pill, &mut menu)?.text,
            "Couldn't open the folder chooser, so type the path instead"
        );
        let failures = menu.read(|cx| shell.read(cx).diagnostics_report().failures);
        assert!(
            failures.iter().any(|failure| {
                failure.message.to_string() == "The folder chooser is unavailable offline"
            }),
            "{failures:?}"
        );
        assert_eq!(menu.read(|cx| panel.read(cx).slideshow_folder(cx)), "");

        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_ui_font_lists_emoji_fallback_once_font_is_available(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let fallbacks = |cx: &mut TestAppContext| cx.update(|cx| materials::ui_font(cx).fallbacks);
        assert_eq!(fallbacks(cx), None);

        // -- Exec
        cx.update(|cx| cx.set_global(materials::EmojiFallback));

        // -- Check
        let listed = fallbacks(cx).ok_or("Should list a font fallback")?;
        assert_eq!(listed.fallback_list(), ["Noto Color Emoji"]);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_load_emoji_fallback_needs_installed_family_or_readable_font_file(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        let text_system = cx.update(|cx| std::sync::Arc::clone(cx.text_system()));
        let installed = ["Noto Color Emoji".to_owned()];
        let missing = scenario_path("no-emoji-font");

        // -- Exec & Check
        assert!(crate::cli::load_emoji_fallback(
            &text_system,
            &installed,
            None
        ));
        assert!(!crate::cli::load_emoji_fallback(&text_system, &[], None));
        assert!(!crate::cli::load_emoji_fallback(
            &text_system,
            &[],
            Some(&missing)
        ));

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_watch_outside_click_offline_shell_starts_no_display_helper(cx: &mut TestAppContext) {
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

// region:    --- Test Support

/// Runs a scenario body and fails the test when the body returns an error.
///
/// `#[gpui_kit::test]` calls the test function as a statement and drops its
/// return value, so a scenario cannot return `Result` to the test harness.
#[gpui_kit::test]
fn test_app_backdrop_tokens_light_wallpaper_draws_a_thinner_bar_than_a_dark_one(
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
        // designed inks still read over it.
        for (tokens, wallpaper) in [(&over_dark, DARK_WALLPAPER), (&over_light, LIGHT_WALLPAPER)] {
            let [red, green, blue] = wallpaper;
            let behind = crate::theme::Color::from_rgb(red, green, blue);
            let shown = tokens.ambient.background.over(behind);
            for ink in [tokens.colors.ink_glass, tokens.colors.ink_glass_2] {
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
fn test_app_backdrop_tokens_window_under_the_bar_raises_it_to_the_worst_case_until_it_leaves(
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
fn test_app_backdrop_tokens_window_within_the_blur_reach_counts_unless_the_blur_is_xray(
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
fn test_app_backdrop_tokens_panel_is_checked_behind_its_card_not_behind_its_shadow_room(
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
fn test_app_backdrop_tokens_slideshow_advance_measures_the_new_wallpaper(cx: &mut TestAppContext) {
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
fn test_app_backdrop_tokens_solid_preferences_and_the_switch_keep_the_worst_case(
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
fn test_app_backdrop_tokens_polls_the_compositor_only_while_a_window_could_change_a_tint(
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

#[gpui_kit::test]
fn test_app_launcher_row_whose_icon_cannot_load_shows_the_letter_tile(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        use crate::services::app_launcher::AppCatalog;
        use crate::services::desktop_entry::parse_desktop_file;

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("launcher-letter");
        let shell = create_shell(cx, &config_path)?;
        let icon_path = config_path.with_extension("png");
        let entry = |icon_path: Option<&Path>| -> Result<_> {
            let body = "[Desktop Entry]\nType=Application\nName=Editor\nExec=true\n";
            let mut entry = parse_desktop_file("editor", body).ok_or("Should parse the entry")?;
            entry.icon_path = icon_path.map(Path::to_path_buf);
            Ok(entry)
        };
        // Whether the one row of the open launcher shows the letter tile.
        let shows_letter = |cx: &mut TestAppContext, icon_path: Option<&Path>| -> Result<bool> {
            let catalog = AppCatalog::from_entries([entry(icon_path)?]);
            cx.update(|cx| {
                shell.update(cx, |shell, cx| {
                    shell.close_launcher(cx);
                    shell.app_catalog = catalog;
                    shell.toggle_launcher(None, cx);
                })
            });
            cx.run_until_parked();
            let launcher = cx
                .update(|cx| shell.read(cx).launcher_window)
                .ok_or("Should open the launcher")?;
            // The image loads off the main thread, and the row is drawn again
            // when it has loaded or failed.
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                cx.update(|cx| launcher.update(cx, |_, window, _| window.refresh()))?;
                cx.run_until_parked();
                let mut launcher_cx = gpui_kit::VisualTestContext::from_window(launcher, cx);
                if launcher_cx.debug_bounds("launcher-letter-tile").is_some() {
                    return Ok(true);
                }
                if Instant::now() > deadline {
                    return Ok(false);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // -- Exec
        let without_icon = shows_letter(cx, None)?;
        // The entry names an icon file that is not an image.
        std::fs::write(&icon_path, "not an image")?;
        let with_unloadable_icon = shows_letter(cx, Some(&icon_path))?;

        // -- Check
        assert!(without_icon);
        assert!(with_unloadable_icon);
        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_launcher(cx)));
        let _ = std::fs::remove_file(&icon_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_bar_tooltip_closes_the_moment_the_launcher_a_panel_or_the_overview_opens(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("tooltip-closes");
        let shell = create_shell(cx, &config_path)?;
        let bar = open_bar(cx, &shell)?;
        // Each surface opens without a pointer, the way `rshell launcher`,
        // `rshell settings`, and a key binding open it.
        type Step = fn(&mut ShellApp, &mut Context<ShellApp>);
        let surfaces: [(&str, Step, Step); 3] = [
            (
                "the launcher",
                |shell, cx| shell.toggle_launcher(None, cx),
                |shell, cx| shell.close_launcher(cx),
            ),
            (
                "Settings in the system menu",
                |shell, cx| {
                    shell.toggle_settings(cx);
                },
                |shell, cx| shell.close_system_menu(cx),
            ),
            (
                "the overview",
                |shell, cx| shell.toggle_overview(cx),
                |shell, cx| shell.hide_overview(cx),
            ),
        ];

        // -- Exec & Check
        for (name, open, close) in surfaces {
            rest_pointer_on(cx, &shell, bar, "tooltip-trigger-network")?;
            let shown = shown_tooltip(cx, &shell).ok_or("Should show the tooltip")?;
            assert!(!tooltip::drawn(shown, cx)?.label.is_empty());

            cx.update(|cx| shell.update(cx, open));
            cx.run_until_parked();
            assert_eq!(shown_tooltip(cx, &shell), None, "{name} closes the tooltip");
            assert!(!cx.windows().contains(&shown), "{name}");

            // While the surface is open, resting on a trigger shows nothing.
            move_pointer_away(cx, bar);
            rest_pointer_on(cx, &shell, bar, "tooltip-trigger-network")?;
            assert_eq!(
                shown_tooltip(cx, &shell),
                None,
                "{name} keeps tooltips away"
            );

            cx.update(|cx| shell.update(cx, close));
            cx.run_until_parked();
            move_pointer_away(cx, bar);
        }
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_bar_tooltip_second_tooltip_replaces_the_first_and_leaves_with_its_trigger(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("tooltip-replace");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.shell_config.shell.show_launcher = true;
            })
        });
        let bar = open_bar(cx, &shell)?;
        let tooltips = |cx: &mut TestAppContext| {
            cx.windows()
                .into_iter()
                .filter(|window| tooltip::drawn(*window, cx).is_ok())
                .count()
        };

        // -- Exec & Check
        rest_pointer_on(cx, &shell, bar, "tooltip-trigger-network")?;
        let first = shown_tooltip(cx, &shell).ok_or("Should show the first tooltip")?;
        assert_eq!(tooltips(cx), 1);

        // Resting on another control replaces the tooltip.
        rest_pointer_on(cx, &shell, bar, "tooltip-trigger-apps")?;
        let second = shown_tooltip(cx, &shell).ok_or("Should show the second tooltip")?;
        assert_ne!(second, first);
        assert!(!cx.windows().contains(&first));
        assert_eq!(tooltips(cx), 1, "at most one tooltip exists");
        let drawn = tooltip::drawn(second, cx)?;
        assert_eq!(drawn.label, "Apps");

        // The tooltip is dark frost under the bar: 6 px under it, with the
        // 4 px rise around its card, and it fades in over 90 ms from 4 px
        // under its place.
        let surface = cx.update_window(second, |_, window, _| window.bounds())?;
        assert_eq!(surface.top(), px(bar::BAR_HEIGHT + 6. - 4.));
        assert_eq!(
            drawn.card,
            Bounds::new(
                gpui_kit::point(px(4.), px(4.)),
                surface.size - size(px(8.), px(8.))
            )
        );
        assert_eq!(drawn.card.size.height, px(30.));
        assert_eq!((drawn.first_offset, drawn.first_opacity), (4., 0.));
        assert_eq!(drawn.duration, Duration::from_millis(90));
        let tokens = cx.read(|cx| shell.read(cx).backdrop_tokens(tooltip::NAMESPACE, None).0);
        assert_eq!(tokens.dark_frost.radius, 8.);
        for behind in [crate::theme::Color::black(), crate::theme::Color::white()] {
            let frost = tokens.dark_frost.background.over(behind);
            assert!(
                tokens.dark_frost.text.contrast_ratio(frost) >= crate::theme::MIN_TEXT_CONTRAST
            );
        }

        // It leaves when the pointer leaves its trigger.
        move_pointer_away(cx, bar);
        assert_eq!(shown_tooltip(cx, &shell), None);
        assert_eq!(tooltips(cx), 0);

        // It leaves when the pointer leaves the bar's surface through its
        // trigger, and the bar's next frames do not bring it back.
        rest_pointer_on(cx, &shell, bar, "tooltip-trigger-network")?;
        let left = shown_tooltip(cx, &shell).ok_or("Should show the tooltip again")?;
        let mut bar_cx = gpui_kit::VisualTestContext::from_window(bar, cx);
        let trigger = bar_cx
            .debug_bounds("tooltip-trigger-network")
            .ok_or("Should draw the trigger")?;
        bar_cx.simulate_event(gpui_kit::MouseExitEvent {
            position: trigger.center(),
            pressed_button: None,
            modifiers: gpui_kit::Modifiers::default(),
        });
        cx.run_until_parked();
        assert!(!cx.windows().contains(&left));
        let delay = cx.read(|cx| shell.read(cx).tokens().motion.tooltip_delay);
        for _ in 0..2 {
            cx.update(|cx| bar.update(cx, |_, window, _| window.refresh()))?;
            cx.run_until_parked();
            cx.executor().advance_clock(delay);
            cx.run_until_parked();
        }
        assert_eq!(shown_tooltip(cx, &shell), None);
        assert_eq!(tooltips(cx), 0);
        move_pointer_away(cx, bar);

        // It leaves when its trigger is pressed, and stays away while the
        // pointer stays on the trigger.
        rest_pointer_on(cx, &shell, bar, "tooltip-trigger-network")?;
        let pressed = shown_tooltip(cx, &shell).ok_or("Should show the tooltip again")?;
        let mut bar_cx = gpui_kit::VisualTestContext::from_window(bar, cx);
        let trigger = bar_cx
            .debug_bounds("tooltip-trigger-network")
            .ok_or("Should draw the trigger")?;
        bar_cx.simulate_mouse_down(
            trigger.center(),
            MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        cx.run_until_parked();
        assert!(!cx.windows().contains(&pressed));
        assert_eq!(shown_tooltip(cx, &shell), None);
        rest_pointer_on(cx, &shell, bar, "tooltip-trigger-network")?;
        assert_eq!(shown_tooltip(cx, &shell), None);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_bar_tooltip_reduced_motion_crossfades_in_place(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("tooltip-reduced-motion");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                let mut preferences = shell.tokens.preferences();
                preferences.reduced_motion = true;
                shell.tokens.set_preferences(preferences);
            })
        });
        let bar = open_bar(cx, &shell)?;

        // -- Exec
        rest_pointer_on(cx, &shell, bar, "tooltip-trigger-network")?;
        let shown = shown_tooltip(cx, &shell).ok_or("Should show the tooltip")?;

        // -- Check
        let drawn = tooltip::drawn(shown, cx)?;
        assert_eq!(drawn.first_offset, 0., "the tooltip stays in place");
        assert_eq!(drawn.first_opacity, 0.);
        assert_eq!(drawn.duration, Duration::from_millis(120));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_dock_tooltip_is_drawn_whole_on_its_own_surface_over_the_dock(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("dock-tooltip");
        let shell = create_shell(cx, &config_path)?;
        connect_with_windows(cx, &shell, &[]);
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.shell_config.shell.show_launcher = true;
            })
        });
        let dock = open_dock(cx, &shell)?;
        let dock_size = cx.update_window(dock, |_, window, _| window.viewport_size())?;
        let tile = gpui_kit::VisualTestContext::from_window(dock, cx)
            .debug_bounds("tooltip-trigger-dock-apps")
            .ok_or("Should draw the Apps tile")?;

        // -- Exec
        rest_pointer_on(cx, &shell, dock, "tooltip-trigger-dock-apps")?;
        let shown = shown_tooltip(cx, &shell).ok_or("Should show the tile's tooltip")?;

        // -- Check
        // The tooltip has a surface of its own, so the dock's 60 px surface
        // cannot clip it.
        assert_ne!(shown, dock);
        assert!(cx.windows().contains(&dock));
        let drawn = tooltip::drawn(shown, cx)?;
        assert_eq!(drawn.label, "Apps");
        let surface = cx.update_window(shown, |_, window, _| window.bounds())?;
        assert_eq!(surface.size, drawn.card.size + size(px(8.), px(8.)));
        // The dock is centred 12 px over the bottom of the 1920 by 1080 test
        // output. The card ends 6 px over the dock, centred on the tile, and
        // the surface stops short of the dock.
        let dock_top = px(1080. - 12.) - dock_size.height;
        let card = Bounds::new(surface.origin + drawn.card.origin, drawn.card.size);
        assert_eq!(card.bottom(), dock_top - px(6.));
        assert!(surface.bottom() < dock_top);
        // The card sits on whole px, so its centre is within half a px.
        let tile_center = (px(1920.) - dock_size.width) / 2. + tile.center().x;
        assert!((card.center().x - tile_center).abs() <= px(0.5));

        // The overview closes a dock tooltip too.
        cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_overview(cx)));
        cx.run_until_parked();
        assert_eq!(shown_tooltip(cx, &shell), None);
        assert!(!cx.windows().contains(&shown));
        cx.update(|cx| shell.update(cx, |shell, cx| shell.hide_overview(cx)));
        cx.run_until_parked();

        // A tile's tooltip goes with its dock.
        move_pointer_away(cx, dock);
        rest_pointer_on(cx, &shell, dock, "tooltip-trigger-dock-apps")?;
        let shown = shown_tooltip(cx, &shell).ok_or("Should show the tooltip again")?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_dock(cx)));
        cx.run_until_parked();
        assert_eq!(shown_tooltip(cx, &shell), None);
        assert!(!cx.windows().contains(&shown));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_sync_dock_is_utility_glass_and_frost_only_with_edge_reveal(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("dock-material");
        let shell = create_shell(cx, &config_path)?;
        connect_with_windows(cx, &shell, &[("0x1", "foot")]);
        let tokens = cx.read(|cx| shell.read(cx).tokens().clone());

        // -- Exec & Check
        // The persistent dock is utility glass with the ink of glass.
        let dock = open_dock(cx, &shell)?;
        let (material, fill, ink) = dock::drawn(dock, cx)?;
        assert_eq!(material, MaterialType::Utility);
        assert_eq!(fill, materials::to_rgba(tokens.utility.background));
        assert_eq!(ink, materials::to_rgba(tokens.colors.ink_glass));

        // With edge reveal the dock waits behind a strip at the screen edge.
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.shell_config.shell.dock_edge_reveal = true;
            })
        });
        let edge = open_dock(cx, &shell)?;
        assert_ne!(edge, dock);
        assert!(
            dock::drawn(edge, cx).is_ok_and(|(material, _, _)| material == MaterialType::Frost)
        );
        let mut edge_cx = gpui_kit::VisualTestContext::from_window(edge, cx);
        edge_cx.simulate_mouse_move(
            gpui_kit::point(px(4.), px(1.)),
            None,
            gpui_kit::Modifiers::default(),
        );
        cx.run_until_parked();
        std::thread::sleep(tokens.motion.dock.reveal_delay + Duration::from_millis(20));

        // Revealed from the edge, the dock exists for seconds, so it is frost.
        let revealed = open_dock(cx, &shell)?;
        assert_ne!(revealed, edge);
        let (material, fill, ink) = dock::drawn(revealed, cx)?;
        assert_eq!(material, MaterialType::Frost);
        assert_eq!(fill, materials::to_rgba(tokens.frost.background));
        assert_eq!(ink, materials::to_rgba(tokens.colors.ink));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_dock_edge_reveal_hides_after_the_pointer_leaves_and_stays_while_it_rests(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("dock-edge-hide");
        let shell = create_shell(cx, &config_path)?;
        connect_with_windows(cx, &shell, &[]);
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.shell_config.shell.show_launcher = true;
                shell.shell_config.shell.dock_edge_reveal = true;
            })
        });
        let timing = cx.read(|cx| shell.read(cx).tokens().motion.dock);
        let margin = Duration::from_millis(20);
        let shown = |cx: &mut TestAppContext| {
            cx.read(|cx| shell.read(cx).dock_target.map(|(_, _, surface, _)| surface))
        };
        // The pointer dwells on the strip at the screen edge until the dock
        // is revealed.
        let reveal = |cx: &mut TestAppContext| -> Result<AnyWindowHandle> {
            let edge = open_dock(cx, &shell)?;
            assert_eq!(shown(cx), Some(dock::Surface::Edge));
            gpui_kit::VisualTestContext::from_window(edge, cx).simulate_mouse_move(
                gpui_kit::point(px(4.), px(1.)),
                None,
                gpui_kit::Modifiers::default(),
            );
            cx.run_until_parked();
            std::thread::sleep(timing.reveal_delay + margin);
            let dock = open_dock(cx, &shell)?;
            assert_eq!(shown(cx), Some(dock::Surface::Dock));
            Ok(dock)
        };

        // -- Exec & Check
        // The dock stays while the pointer rests on a tile, past the time
        // the pointer has to reach it and past the hide delay.
        let dock = reveal(cx)?;
        let mut dock_cx = gpui_kit::VisualTestContext::from_window(dock, cx);
        let tile = dock_cx
            .debug_bounds("tooltip-trigger-dock-apps")
            .ok_or("Should draw the Apps tile")?;
        dock_cx.simulate_mouse_move(tile.center(), None, gpui_kit::Modifiers::default());
        cx.run_until_parked();
        std::thread::sleep(timing.enter_timeout + margin);
        assert_eq!(open_dock(cx, &shell)?, dock);
        cx.update(|cx| dock.update(cx, |_, window, _| window.refresh()))?;
        cx.run_until_parked();
        std::thread::sleep(timing.hide_delay + margin);
        assert_eq!(open_dock(cx, &shell)?, dock);
        assert_eq!(shown(cx), Some(dock::Surface::Dock));

        // It hides once the pointer has left its surface, wherever the
        // pointer left from.
        let leaves = [
            ("a tile", tile.center()),
            ("the padding", gpui_kit::point(px(3.), tile.center().y)),
            ("the top edge", gpui_kit::point(tile.center().x, px(0.))),
        ];
        let mut dock = dock;
        for (name, position) in leaves {
            let mut dock_cx = gpui_kit::VisualTestContext::from_window(dock, cx);
            dock_cx.simulate_mouse_move(position, None, gpui_kit::Modifiers::default());
            dock_cx.simulate_event(gpui_kit::MouseExitEvent {
                position,
                pressed_button: None,
                modifiers: gpui_kit::Modifiers::default(),
            });
            cx.run_until_parked();
            // The dock's next frame tests hover against the place the
            // pointer left from, and GPUI reports the dock hovered again.
            cx.update(|cx| dock.update(cx, |_, window, _| window.refresh()))?;
            cx.run_until_parked();
            std::thread::sleep(timing.hide_delay + margin);
            let edge = open_dock(cx, &shell)?;
            assert_ne!(edge, dock, "leaving from {name} hides the dock");
            assert_eq!(shown(cx), Some(dock::Surface::Edge), "{name}");
            assert!(!cx.windows().contains(&dock), "{name}");
            dock = reveal(cx)?;
        }
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_bar_tooltip_closes_when_its_surface_draws_a_frame_without_its_control(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("tooltip-control-gone");
        let shell = create_shell(cx, &config_path)?;
        // The weather is on the bar only while there is a reading.
        let set_weather = |cx: &mut TestAppContext, shown: bool| {
            cx.update(|cx| {
                shell.update(cx, |shell, cx| {
                    shell.weather = shown.then(|| crate::services::weather::Reading {
                        condition: "Clear".to_owned(),
                        temperature: 21,
                    });
                    cx.notify();
                })
            });
            cx.run_until_parked();
        };
        set_weather(cx, true);
        let bar = open_bar(cx, &shell)?;

        // -- Exec & Check
        rest_pointer_on(cx, &shell, bar, "tooltip-trigger-weather")?;
        let shown = shown_tooltip(cx, &shell).ok_or("Should show the weather's tooltip")?;
        assert_eq!(tooltip::drawn(shown, cx)?.label, "Lima, Clear, 21°C");

        // A frame that draws the control again keeps its tooltip.
        cx.update(|cx| shell.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        cx.update(|cx| bar.update(cx, |_, window, _| window.refresh()))?;
        cx.run_until_parked();
        assert_eq!(shown_tooltip(cx, &shell), Some(shown));

        // The reading goes while the pointer rests where the control was.
        // No pointer event follows, and the bar's frame closes the tooltip.
        set_weather(cx, false);
        assert_eq!(shown_tooltip(cx, &shell), None);
        assert!(!cx.windows().contains(&shown));

        // The control comes back under the resting pointer and goes again
        // before the tooltip delay has passed: nothing opens.
        set_weather(cx, true);
        let mut bar_cx = gpui_kit::VisualTestContext::from_window(bar, cx);
        let trigger = bar_cx
            .debug_bounds("tooltip-trigger-weather")
            .ok_or("Should draw the weather")?;
        bar_cx.simulate_mouse_move(trigger.center(), None, gpui_kit::Modifiers::default());
        cx.run_until_parked();
        set_weather(cx, false);
        let delay = cx.read(|cx| shell.read(cx).tokens().motion.tooltip_delay);
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        assert_eq!(shown_tooltip(cx, &shell), None);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_osd_pill_carries_its_shadow_on_a_surface_with_room_and_blurs_only_the_pill(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-depth");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Check
        let drawn = osd::drawn(pill, cx)?;
        let surface = cx.update_window(pill, |_, window, _| window.bounds().size)?;
        assert_eq!(surface, drawn.surface);
        // The pill is still 40 px tall and 8 px under the bar, where its
        // surface starts. The surface adds 32 px at each side and 44 px
        // below for frost's shadow.
        assert_eq!(drawn.pill.origin, gpui_kit::point(px(32.), px(8.)));
        assert_eq!(drawn.pill.size.height, px(40.));
        assert_eq!(
            surface,
            size(drawn.pill.size.width + px(64.), px(8. + 40. + 44.))
        );
        // The compositor blurs the pill and none of the room around it. The
        // surface takes no pointer input anywhere, as the pill never has.
        let covers = |x: f32, y: f32| {
            drawn.blurred.iter().any(|&(left, top, width, height)| {
                let (x, y) = (x as i32, y as i32);
                x >= left && y >= top && x < left + width && y < top + height
            })
        };
        let middle = f32::from(drawn.pill.center().x);
        assert!(covers(middle, 28.));
        assert!(!covers(16., 28.), "the room beside the pill");
        assert!(!covers(middle, 4.), "the gap under the bar");
        assert!(!covers(middle, 70.), "the room under the pill");
        assert!(!covers(33., 9.), "the pill's rounded end");

        // A failure keeps its danger tone on the same surface.
        cx.update(|cx| shell.update(cx, |shell, _| shell.next_keyboard_layout()));
        assert_eq!(sync_osd(cx, &shell)?, Some(pill));
        let failure = osd::drawn(pill, cx)?;
        assert!(failure.failure);
        assert_eq!(failure.pill.origin, drawn.pill.origin);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_sync_notification_toast_long_body_is_clamped_to_two_lines_with_an_ellipsis(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("toast-ellipsis");
        let shell = create_shell(cx, &config_path)?;
        connect_with_windows(cx, &shell, &[]);
        let body = "Did you see the new dock? The icons look much calmer now, but the toast \
                    still feels heavy and the body runs on for far longer than two lines hold.";

        let body_bounds = |cx: &mut TestAppContext, toast| {
            gpui_kit::VisualTestContext::from_window(toast, cx)
                .debug_bounds("notification-toast-body")
                .ok_or("Should draw the body")
        };

        // -- Exec
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(NotificationId::new("Messages", 1), "Messages", "Ana", "Hi"),
        )?;
        let line = body_bounds(cx, toast)?;
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(NotificationId::new("Messages", 2), "Messages", "Ana", body),
        )?;

        // -- Check
        // The body keeps to two lines, and the card keeps its size.
        let drawn = body_bounds(cx, toast)?;
        assert_eq!(drawn.size.height, line.size.height * 2.);
        let card = cx.update_window(toast, |view, _, cx| -> Result<_> {
            let view = view
                .downcast::<toast::ToastView>()
                .map_err(|_| "Should hold the toast")?;
            Ok(view.read(cx).card())
        })??;
        let card = card.ok_or("Should have placed the card")?;
        assert_eq!(card.size, size(px(352.), px(132.)));
        assert!(drawn.bottom() <= card.bottom());
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_launcher_tab_reaches_the_last_row_and_enter_launches_it(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("launcher-tab");
        let shell = create_shell(cx, &config_path)?;
        let (launcher, view, launches, _results) =
            open_launcher(cx, &shell, &["Alpha", "Beta", "Gamma"])?;
        let mut launcher = gpui_kit::VisualTestContext::from_window(launcher, cx);
        let focused_row = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| view.read(cx).rows.focused(window))
        };
        let selected =
            |cx: &mut gpui_kit::VisualTestContext| cx.read(|cx| view.read(cx).selected_id.clone());

        // -- Exec & Check
        // The query has the keyboard when the launcher opens, and Tab goes
        // down the rows in order. The selection follows the keyboard.
        assert_eq!(focused_row(&mut launcher), None);
        for (row, id) in ["alpha", "beta", "gamma"].into_iter().enumerate() {
            press_key(&mut launcher, "tab");
            assert_eq!(focused_row(&mut launcher), Some(row));
            assert_eq!(selected(&mut launcher).as_deref(), Some(id));
        }
        // Shift+Tab goes back a row, and the arrow keys move the keyboard
        // with the selection.
        press_key(&mut launcher, "shift-tab");
        assert_eq!(focused_row(&mut launcher), Some(1));
        press_key(&mut launcher, "down");
        assert_eq!(focused_row(&mut launcher), Some(2));
        assert!(launches.try_recv().is_err());

        // Enter on the last row launches it. Space does the same.
        press_key(&mut launcher, "enter");
        let LauncherCommand::Launch { id, .. } = launches.try_recv()?;
        assert_eq!(id, "gamma");

        // Tab from the last row returns to the query, and Shift+Tab from
        // the query goes to the last row.
        press_key(&mut launcher, "tab");
        assert_eq!(focused_row(&mut launcher), None);
        press_key(&mut launcher, "shift-tab");
        assert_eq!(focused_row(&mut launcher), Some(2));

        // Escape closes the launcher from a row too.
        launcher.simulate_keystrokes("escape");
        let closing = launcher.read(|cx| {
            shell.read(cx).launcher_window.is_none() || view.read(cx).motion.retracting()
        });
        assert!(closing);

        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_launcher(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_launcher_typing_after_opening_filters_without_a_click(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("launcher-typing");
        let shell = create_shell(cx, &config_path)?;
        let (launcher, view, launches, _results) =
            open_launcher(cx, &shell, &["Alpha", "Beta", "Gamma"])?;
        let mut launcher = gpui_kit::VisualTestContext::from_window(launcher, cx);
        let listed = |cx: &mut gpui_kit::VisualTestContext| {
            cx.read(|cx| {
                let view = view.read(cx);
                view.matching_items(cx)
                    .into_iter()
                    .map(|item| item.id)
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(listed(&mut launcher), ["alpha", "beta", "gamma"]);

        // -- Exec
        launcher.simulate_input("be");
        launcher.run_until_parked();

        // -- Check
        assert_eq!(listed(&mut launcher), ["beta"]);
        // Enter in the query still launches the selected row.
        press_key(&mut launcher, "enter");
        let LauncherCommand::Launch { id, .. } = launches.try_recv()?;
        assert_eq!(id, "beta");

        // Typing on a row goes to the query too, and takes the keyboard
        // back there.
        press_key(&mut launcher, "tab");
        let focused_row = launcher.update(|window, cx| view.read(cx).rows.focused(window));
        assert_eq!(focused_row, Some(0));
        let handle = launcher.window_handle();
        launcher.dispatch_keystroke(
            handle,
            gpui_kit::Keystroke {
                key: "t".to_owned(),
                key_char: Some("t".to_owned()),
                ..Default::default()
            },
        );
        launcher.run_until_parked();
        assert_eq!(launcher.read(|cx| view.read(cx).query.clone()), "bet");
        assert_eq!(listed(&mut launcher), ["beta"]);
        let focused_row = launcher.update(|window, cx| view.read(cx).rows.focused(window));
        assert_eq!(focused_row, None);
        launcher.simulate_input("a");
        launcher.run_until_parked();
        assert_eq!(launcher.read(|cx| view.read(cx).query.clone()), "beta");

        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_launcher(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_clipboard_history_tab_reaches_the_button_and_enter_activates_each_stop(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("clipboard-tab");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.shell_config.shell.clipboard_history = true;
                shell.clipboard_history.insert("older");
                shell.clipboard_history.insert("newer");
                shell.toggle_clipboard_history(None, cx);
            })
        });
        cx.run_until_parked();
        let (handle, page) = cx.read(|cx| {
            let shell = shell.read(cx);
            (shell.clipboard_window, shell.clipboard_entity.clone())
        });
        let handle = handle.ok_or("Should open the clipboard history window")?;
        let page = page.ok_or("Should hold the clipboard history page")?;
        let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
        let focused_row = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, cx| page.read(cx).rows.focused(window))
        };
        let copied = |cx: &mut gpui_kit::VisualTestContext| {
            cx.read_from_clipboard().and_then(|item| item.text())
        };

        // -- Exec & Check
        // Tab stops on each entry, newest first, and the selection follows.
        assert_eq!(focused_row(&mut window), None);
        press_key(&mut window, "tab");
        assert_eq!(focused_row(&mut window), Some(0));
        press_key(&mut window, "tab");
        assert_eq!(focused_row(&mut window), Some(1));
        assert_eq!(window.read(|cx| page.read(cx).selected_index), 1);
        // Space copies the entry that has the keyboard.
        press_key(&mut window, "space");
        assert_eq!(copied(&mut window).as_deref(), Some("older"));
        // The arrow keys still move the selection, and the keyboard with it.
        press_key(&mut window, "up");
        assert_eq!(focused_row(&mut window), Some(0));
        press_key(&mut window, "enter");
        assert_eq!(copied(&mut window).as_deref(), Some("newer"));

        // The last stop is the button, and Enter clears the history.
        press_key(&mut window, "tab");
        press_key(&mut window, "tab");
        assert_eq!(focused_row(&mut window), None);
        assert_eq!(
            window.read(|cx| shell.read(cx).clipboard_history().len()),
            2
        );
        press_key(&mut window, "enter");
        assert_eq!(
            window.read(|cx| shell.read(cx).clipboard_history().len()),
            0
        );

        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_clipboard_history(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_overview_tab_reaches_the_last_window_and_enter_activates_it(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("overview-tab");
        let shell = create_shell(cx, &config_path)?;
        let queue = connect_with_windows(cx, &shell, &[]);
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                let workspace = WorkspaceId::new(1);
                let state = shell.coordinator.state_mut();
                state.add_workspace(crate::domain::Workspace::new(workspace, 1));
                for (address, title) in [("0x1", "Terminal"), ("0x2", "Editor")] {
                    state.add_window(crate::domain::Window::new(
                        WindowId::new(address.to_owned()),
                        title,
                        Some(workspace),
                        None,
                    ));
                }
                shell.open_overview_panel(cx);
            })
        });
        cx.run_until_parked();
        let overview = cx
            .read(|cx| shell.read(cx).overview_panel)
            .ok_or("Should open the overview")?;
        let mut overview = gpui_kit::VisualTestContext::from_window(overview, cx);

        // -- Exec
        // The stops are the workspace and then its two windows.
        for _ in 0..3 {
            press_key(&mut overview, "tab");
        }
        press_key(&mut overview, "enter");

        // -- Check
        assert_eq!(queue.take_window_activations(), ["0x2"]);

        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_overview_panel(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_tab_scrolls_the_control_it_reaches_into_view(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-tab-scroll");
        let shell = create_shell(cx, &config_path)?;
        let (menu, panel) = open_settings(cx, &shell)?;
        let mut menu = gpui_kit::VisualTestContext::from_window(menu, cx);
        // The page's viewport and how far its contents are scrolled.
        let page = |cx: &mut gpui_kit::VisualTestContext| {
            cx.read(|cx| {
                let scroll = &panel.read(cx).scroll;
                (scroll.bounds(), scroll.offset().y)
            })
        };
        let last = |cx: &mut gpui_kit::VisualTestContext| {
            cx.debug_bounds("apply-slideshow")
                .ok_or("Should draw Apply Slideshow")
        };
        // The Wallpaper page is taller than the panel, so its last control
        // starts below the fold.
        menu.run_until_parked();
        let (viewport, offset) = page(&mut menu);
        assert_eq!(offset, px(0.));
        assert!(last(&mut menu)?.bottom() > viewport.bottom());
        assert_eq!(menu.read(|cx| panel.read(cx).status.clone()), None);

        // -- Exec
        // Two buttons in the title bar, four tabs, and eleven controls on
        // the page: the last is Apply Slideshow.
        for _ in 0..17 {
            press_key(&mut menu, "tab");
        }

        // -- Check
        // The page scrolled, and the control and its rings are inside it.
        let (viewport, offset) = page(&mut menu);
        let shown = last(&mut menu)?;
        let tokens = menu.read(|cx| shell.read(cx).tokens().clone());
        let rings = px(controls::focus_room(controls::FocusShape::Droplet, &tokens));
        assert!(offset < px(0.));
        assert!(shown.top() >= viewport.top());
        assert!(shown.bottom() + rings <= viewport.bottom() + px(1.));
        // It is the control that has the keyboard: Space applies the
        // slideshow.
        press_key(&mut menu, "space");
        assert!(menu.read(|cx| panel.read(cx).status.is_some()));

        // Shift+Tab back to the page's first control scrolls it into view
        // again, and the last control leaves.
        let first = |cx: &mut gpui_kit::VisualTestContext| {
            cx.debug_bounds("fit-fill")
                .ok_or("Should draw the Fill segment")
        };
        assert!(first(&mut menu)?.top() < viewport.top());
        for _ in 0..10 {
            press_key(&mut menu, "shift-tab");
        }
        let (viewport, back) = page(&mut menu);
        let shown = first(&mut menu)?;
        assert!(back > offset);
        assert!(shown.top() >= viewport.top() && shown.bottom() <= viewport.bottom());
        assert!(last(&mut menu)?.bottom() > viewport.bottom());

        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_clipboard_history_tab_and_arrows_scroll_the_entry_into_view(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("clipboard-scroll");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.shell_config.shell.clipboard_history = true;
                for entry in 0..24 {
                    shell.clipboard_history.insert(format!("entry {entry}"));
                }
                shell.toggle_clipboard_history(None, cx);
            })
        });
        cx.run_until_parked();
        let (handle, page) = cx.read(|cx| {
            let shell = shell.read(cx);
            (shell.clipboard_window, shell.clipboard_entity.clone())
        });
        let handle = handle.ok_or("Should open the clipboard history window")?;
        let page = page.ok_or("Should hold the clipboard history page")?;
        let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
        let viewport =
            |cx: &mut gpui_kit::VisualTestContext| cx.read(|cx| page.read(cx).scroll.bounds());
        let inside = |cx: &mut gpui_kit::VisualTestContext, entry: &'static str| -> Result<bool> {
            let bounds = cx
                .debug_bounds(entry)
                .ok_or_else(|| format!("Should draw {entry}"))?;
            let viewport = viewport(cx);
            Ok(bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom())
        };
        // The list is longer than its panel.
        window.run_until_parked();
        assert!(inside(&mut window, "clipboard-entry-0")?);
        assert!(!inside(&mut window, "clipboard-entry-23")?);

        // -- Exec & Check
        // Tab walks down the entries, and the list follows.
        for _ in 0..24 {
            press_key(&mut window, "tab");
        }
        assert_eq!(
            window.update(|window, cx| page.read(cx).rows.focused(window)),
            Some(23)
        );
        assert!(inside(&mut window, "clipboard-entry-23")?);
        assert!(!inside(&mut window, "clipboard-entry-0")?);

        // Down wraps to the first entry, and the list follows it back.
        press_key(&mut window, "down");
        assert_eq!(window.read(|cx| page.read(cx).selected_index), 0);
        assert!(inside(&mut window, "clipboard-entry-0")?);

        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_clipboard_history(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_focused_droplet_draws_two_rings_and_other_controls_one(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        use crate::theme::controls::FocusShape;

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-focus-shapes");
        let shell = create_shell(cx, &config_path)?;
        let tokens = cx.read(|cx| shell.read(cx).tokens().clone());

        // -- Exec
        let rectangle = controls::focus_rings(FocusShape::Rectangle, &tokens);
        let droplet = controls::focus_rings(FocusShape::Droplet, &tokens);
        let input = controls::focus_rings(FocusShape::Input, &tokens);

        // -- Check
        // A rounded rectangle draws one ring that stands off it.
        let [ring] = rectangle.as_slice() else {
            return Err("a rounded rectangle should draw one ring".into());
        };
        assert!(ring.gap > 0. && ring.width > 0.);
        // A droplet draws two: a softer one outside the first.
        let [inner, halo] = droplet.as_slice() else {
            return Err("a droplet should draw two rings".into());
        };
        assert!(halo.gap >= inner.gap + inner.width);
        assert!(halo.color.a < inner.color.a);
        assert_ne!(inner, ring);
        // A text input draws its ring at its edge, around an accent border.
        let [edge] = input.as_slice() else {
            return Err("a text input should draw one ring".into());
        };
        assert_eq!(edge.gap, 0.);
        assert_ne!(edge, ring);
        // The droplet's rings reach furthest, and Settings keeps that room.
        assert!(
            controls::focus_room(FocusShape::Droplet, &tokens)
                > controls::focus_room(FocusShape::Rectangle, &tokens)
        );

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_toggle_settings_night_light_failure_shows_a_sentence_and_logs_the_raw_error(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        use crate::services::night_light::{State, Update};

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-night-light");
        let shell = create_shell(cx, &config_path)?;
        let (menu, panel) = open_settings(cx, &shell)?;
        let mut menu = gpui_kit::VisualTestContext::from_window(menu, cx);
        click_control(&mut menu, "page-shell")?;
        assert!(menu.debug_bounds("settings-night-light-note").is_none());
        // What the worker reports when the service manager is not installed.
        let raw = crate::Failure::from(crate::Error::from(std::io::Error::from_raw_os_error(2)));
        assert!(raw.to_string().contains("os error 2"));
        let recorded = |cx: &mut gpui_kit::VisualTestContext| {
            cx.read(|cx| {
                shell
                    .read(cx)
                    .failure_history
                    .entries()
                    .map(|entry| (entry.action.clone(), entry.message.clone()))
                    .collect::<Vec<_>>()
            })
        };

        // -- Exec
        menu.update(|_, cx| {
            panel.update(cx, |panel, cx| {
                panel.apply_night_light(Update::Status(Err(raw.clone())), cx)
            })
        });
        menu.run_until_parked();

        // -- Check
        // The row shows a sentence a person can act on, never the raw error.
        let note = menu
            .read(|cx| panel.read(cx).night_light_note())
            .ok_or("Should show a sentence under Night Light")?;
        assert_eq!(note, Mishap::NightLightUnavailable.sentence());
        assert!(!note.contains("os error"), "{note}");
        assert!(menu.debug_bounds("settings-night-light-note").is_some());
        // The raw error is in Diagnostics.
        assert_eq!(
            recorded(&mut menu),
            [("Read Night Light status".to_owned(), raw.clone())]
        );

        // A switch that fails says which way it failed.
        menu.update(|_, cx| {
            panel.update(cx, |panel, cx| {
                let update = Update::Completed {
                    status: Ok(State::Inactive),
                    error: Some(raw.clone()),
                };
                panel.apply_night_light(update, cx)
            })
        });
        let note = menu
            .read(|cx| panel.read(cx).night_light_note())
            .ok_or("Should show why the switch failed")?;
        assert_eq!(note, "Couldn't turn on Night Light");
        assert_eq!(recorded(&mut menu).len(), 2);

        // A reading that works clears the sentence.
        menu.update(|_, cx| {
            panel.update(cx, |panel, cx| {
                panel.apply_night_light(Update::Status(Ok(State::Inactive)), cx)
            })
        });
        assert_eq!(menu.read(|cx| panel.read(cx).night_light_note()), None);

        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

fn run_scenario(cx: &mut TestAppContext, body: impl FnOnce(&mut TestAppContext) -> Result<()>) {
    if let Err(err) = body(cx) {
        panic!("the scenario returned an error: {err}");
    }
}

/// Opens Settings and returns the menu window that holds it and its panel.
fn open_settings(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<(AnyWindowHandle, Entity<settings::SettingsPanel>)> {
    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    cx.run_until_parked();
    let (menu, panel) = cx.read(|cx| {
        let shell = shell.read(cx);
        (shell.system_menu_window, shell.settings_entity.clone())
    });
    Ok((
        menu.ok_or("Should open the system menu window")?,
        panel.ok_or("Should have the Settings panel")?,
    ))
}

/// Opens the launcher over a catalog of applications with these names. It
/// returns the launcher's window and view, the commands the shell sends to
/// its launcher worker, and that worker's end of the result channel.
#[expect(
    clippy::type_complexity,
    reason = "one helper returns the four ends a launcher scenario drives"
)]
fn open_launcher(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    names: &[&str],
) -> Result<(
    AnyWindowHandle,
    Entity<LauncherView>,
    mpsc::Receiver<LauncherCommand>,
    mpsc::Sender<LauncherResult>,
)> {
    use crate::services::app_launcher::{AppCatalog, LauncherWorker};
    use crate::services::desktop_entry::parse_desktop_file;

    let entries = names
        .iter()
        .map(|name| {
            let body = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\n");
            parse_desktop_file(&name.to_lowercase(), &body).ok_or("Should parse the entry")
        })
        .collect::<core::result::Result<Vec<_>, _>>()?;
    let (cmd_tx, launches) = mpsc::channel();
    let (results, result_rx) = mpsc::channel();
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.app_catalog = AppCatalog::from_entries(entries);
            shell.launcher_worker = Some(LauncherWorker { cmd_tx, result_rx });
            shell.toggle_launcher(None, cx);
        })
    });
    cx.run_until_parked();
    let (window, view) = cx.read(|cx| {
        let shell = shell.read(cx);
        (shell.launcher_window, shell.launcher_entity.clone())
    });
    Ok((
        window.ok_or("Should open the launcher")?,
        view.ok_or("Should hold the launcher view")?,
        launches,
        results,
    ))
}

/// Clicks the middle of the control drawn with this id, as a pointer would.
fn click_control(cx: &mut gpui_kit::VisualTestContext, id: &'static str) -> Result<()> {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .ok_or_else(|| format!("Should draw the control {id}"))?;
    cx.simulate_click(bounds.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    Ok(())
}

/// Presses and releases one key. A control acts when the key comes up.
fn press_key(cx: &mut gpui_kit::VisualTestContext, key: &str) {
    cx.simulate_keystrokes(key);
    let os = cx.read(|cx| cx.platform_info().os);
    if let Ok(keystroke) = gpui_kit::Keystroke::parse_with_os(key, os) {
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    }
    cx.run_until_parked();
}

/// Applies the panel's pending settings and waits for the shell to take them.
fn apply_settings(
    cx: &mut gpui_kit::VisualTestContext,
    shell: &Entity<ShellApp>,
    panel: &Entity<settings::SettingsPanel>,
) -> Result<crate::services::shell_config::ShellConfig> {
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.apply_pending_config(cx)));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let result =
            cx.update(|_, cx| shell.update(cx, |shell, cx| shell.poll_shell_config_result(cx)));
        match result {
            Some(ConfigResult::Accepted(config)) => {
                cx.run_until_parked();
                return Ok(config);
            }
            Some(ConfigResult::Rejected(message)) => {
                return Err(format!("Settings were rejected: {message}").into());
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            None => return Err("the Settings worker did not return a result".into()),
        }
    }
}

fn scenario_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "rshell-scenario-{}-{name}.json",
        std::process::id()
    ))
}

fn create_shell(cx: &TestAppContext, config_path: &Path) -> Result<Entity<ShellApp>> {
    let runtimes = StartupRuntimes::start_for_test(config_path)?;
    Ok(cx.update(|cx| cx.new(|cx| ShellApp::new_for_test(cx, runtimes))))
}

/// Gives the shell a live compositor session with these `(address, class)`
/// windows in its state and dock, and returns the session's command queue.
fn connect_with_windows(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    windows: &[(&str, &str)],
) -> crate::services::session::CommandQueue {
    let queue = crate::services::session::CommandQueue::default();
    cx.update(|cx| {
        shell.update(cx, |shell, _| {
            shell.session = Session::from_queue(&queue);
            shell.availability.connected(1);
            shell.availability.snapshot_received(1);
            for &(address, class) in windows {
                shell.coordinator.state_mut().add_window(
                    crate::domain::Window::new(
                        WindowId::new(address.to_owned()),
                        class,
                        None,
                        None,
                    )
                    .with_app_id(class),
                );
            }
            shell.refresh_dock();
        })
    });
    queue
}

/// Posts a notification the way the D-Bus server does, lets the shell show
/// its toast, and returns the toast window.
fn post_notification(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    notification: Notification,
) -> Result<AnyWindowHandle> {
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            let revision = {
                let mut coordinator = shell
                    .notification_coordinator
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                coordinator.receive_confirmed(notification.id().clone(), notification);
                coordinator.state().revision()
            };
            shell.sync_notification_toast(revision, cx);
        })
    });
    cx.run_until_parked();
    let toast = cx.read(|cx| shell.read(cx).toast_window);
    Ok(toast.ok_or("Should show the notification toast")?)
}

/// Clicks the summary text of the toast, away from its close button.
fn click_toast_body(cx: &mut TestAppContext, toast: AnyWindowHandle) -> Result<()> {
    let card = cx
        .update_window(toast, |view, _, cx| {
            let view = view.downcast::<toast::ToastView>().ok()?;
            view.read(cx).card()
        })?
        .ok_or("Should have placed the toast's card")?;
    let mut toast_cx = gpui_kit::VisualTestContext::from_window(toast, cx);
    toast_cx.simulate_click(
        card.origin + gpui_kit::point(px(120.), px(40.)),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    Ok(())
}

fn assert_toast_hidden_and_history_kept(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    id: &NotificationId,
) -> Result<()> {
    cx.read(|cx| -> Result<()> {
        let shell = shell.read(cx);
        assert!(shell.notification_toast.is_none());
        assert!(shell.toast_window.is_none());
        assert_eq!(shell.notification_unread_count(), 1);
        let coordinator = shell
            .notification_coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let tracked = coordinator
            .state()
            .tracked(id)
            .ok_or("Should keep the notification in history")?;
        assert_eq!(tracked.close_reason, None);
        Ok(())
    })
}

/// Polls the wallpaper worker until it returns the result of the latest apply.
fn wait_for_wallpaper_result(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<crate::services::wallpaper_runtime::ApplyResult> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = cx.update(|cx| shell.update(cx, |shell, _| shell.poll_wallpaper_results()));
        match result {
            Some(result) => return Ok(result),
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            None => return Err("the wallpaper worker did not return a result".into()),
        }
    }
}

/// A wallpaper of one dark colour.
const DARK_WALLPAPER: [u8; 3] = [0x10, 0x14, 0x18];

/// A wallpaper of one light colour.
const LIGHT_WALLPAPER: [u8; 3] = [0xF4, 0xF4, 0xF0];

/// Shows a wallpaper of one `colour`, saved at `path`.
fn show_wallpaper(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    path: &Path,
    colour: [u8; 3],
) -> Result<()> {
    image::RgbImage::from_pixel(64, 36, image::Rgb(colour)).save(path)?;
    cx.update(|cx| {
        shell.update(cx, |shell, _| {
            shell.apply_wallpaper_static(path.to_string_lossy().into_owned())
        })
    });
    let result = wait_for_wallpaper_result(cx, shell)?;
    cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(result, cx)));
    Ok(())
}

/// Gives the shell the compositor's report of one 1280x720 output that
/// shows the wallpaper, the bar, and `windows`, blurred with `blur`.
fn report_surfaces(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    windows: &[Area],
    blur: Blur,
) {
    report_layers(cx, shell, windows, &[], blur);
}

/// The same report as [`report_surfaces`], with `above` mapped over the bar.
fn report_layers(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    windows: &[Area],
    above: &[(&str, Area)],
    blur: Blur,
) {
    let mut layers = vec![
        (
            backdrop::WALLPAPER_NAMESPACE.to_owned(),
            Area::new(0, 0, 1280, 720),
        ),
        (BAR_NAMESPACE.to_owned(), Area::new(0, 0, 1280, 36)),
    ];
    layers.extend(
        above
            .iter()
            .map(|(namespace, area)| ((*namespace).to_owned(), *area)),
    );
    let layout = SurfaceLayout {
        outputs: vec![OutputSurfaces {
            name: "TEST-1".to_owned(),
            size: [1280, 720],
            windows: windows.to_vec(),
            layers,
        }],
        blur,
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
}

/// The tokens the bar draws with once the wallpaper is measured and the
/// fade to them has ended.
fn settled_bar_tokens(cx: &mut TestAppContext, shell: &Entity<ShellApp>) -> Result<Tokens> {
    settled_tokens(cx, shell, BAR_NAMESPACE)
}

/// The tokens the surface `namespace` draws with once the wallpaper is
/// measured and the fade to them has ended.
fn settled_tokens(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    namespace: &str,
) -> Result<Tokens> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        let (tokens, moving) = cx.read(|cx| shell.read(cx).backdrop_tokens(namespace, None));
        if !moving {
            return Ok(tokens);
        }
        if Instant::now() > deadline {
            return Err(format!("the backdrop of {namespace} did not settle").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn remove_scenario_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("json.tmp"));
}

/// What `wpctl` prints on stderr when no PipeWire server is running.
const WPCTL_WITHOUT_PIPEWIRE: &str = "W 17:51:40.851884       mod.rt ../pipewire-1.6.9/src/modules/module-rt.c:975:rtkit_get_bus: Realtime scheduling disabled: insufficient realtime privileges\nCould not connect to PipeWire";

/// Retracts the system menu, waits out its close animation, and draws the
/// frame that ends it. Tasks that frame starts have not run on return.
fn draw_retracted_menu(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    menu: AnyWindowHandle,
) -> Result<()> {
    let close = cx.read(|cx| shell.read(cx).tokens.motion.popover.close);
    cx.update(|cx| shell.update(cx, |shell, cx| shell.retract_system_menu(false, cx)));
    std::thread::sleep(close + Duration::from_millis(40));
    cx.update(|cx| menu.update(cx, |_, window, _| window.refresh()))?;
    Ok(())
}

/// Opens the bar the way startup does, with the shell as its root view.
fn open_bar(cx: &mut TestAppContext, shell: &Entity<ShellApp>) -> Result<AnyWindowHandle> {
    let bar = cx.update(|cx| -> Result<_> {
        let root = shell.clone();
        let bar = cx.open_window(WindowOptions::default(), move |_, _| root)?;
        Ok(AnyWindowHandle::from(bar))
    })?;
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.bar_window = Some(bar);
            cx.notify();
        })
    });
    cx.run_until_parked();
    Ok(bar)
}

/// Where the bar draws its workspaces, its title, and its status cluster.
fn bar_layout(
    cx: &mut TestAppContext,
    bar: AnyWindowHandle,
) -> Result<[Bounds<gpui_kit::Pixels>; 3]> {
    cx.update(|cx| bar.update(cx, |_, window, _| window.refresh()))?;
    cx.run_until_parked();
    let mut bar_cx = gpui_kit::VisualTestContext::from_window(bar, cx);
    let mut bounds = |selector: &'static str| {
        bar_cx
            .debug_bounds(selector)
            .ok_or(format!("Should draw {selector}"))
    };
    Ok([
        bounds("bar-workspaces")?,
        bounds("bar-title")?,
        bounds("bar-status")?,
    ])
}

/// Rests the pointer on the element `selector` of `window` for the tooltip
/// delay.
fn rest_pointer_on(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    window: AnyWindowHandle,
    selector: &'static str,
) -> Result<()> {
    cx.update(|cx| window.update(cx, |_, window, _| window.refresh()))?;
    cx.run_until_parked();
    let mut window_cx = gpui_kit::VisualTestContext::from_window(window, cx);
    let trigger = window_cx
        .debug_bounds(selector)
        .ok_or(format!("Should draw {selector}"))?;
    window_cx.simulate_mouse_move(trigger.center(), None, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    let delay = cx.read(|cx| shell.read(cx).tokens().motion.tooltip_delay);
    cx.executor().advance_clock(delay);
    cx.run_until_parked();
    Ok(())
}

/// Moves the pointer off every control of `window`.
fn move_pointer_away(cx: &mut TestAppContext, window: AnyWindowHandle) {
    let mut window_cx = gpui_kit::VisualTestContext::from_window(window, cx);
    window_cx.simulate_mouse_move(
        gpui_kit::point(px(-10.), px(-10.)),
        None,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
}

/// The tooltip's surface, when one is shown.
fn shown_tooltip(cx: &mut TestAppContext, shell: &Entity<ShellApp>) -> Option<AnyWindowHandle> {
    cx.read(|cx| shell.read(cx).tooltips.window())
}

/// Runs the dock step of the shell's poll loop on a workspace that shows the
/// dock, and returns the dock's surface.
fn open_dock(cx: &mut TestAppContext, shell: &Entity<ShellApp>) -> Result<AnyWindowHandle> {
    cx.update(|cx| shell.update(cx, |shell, cx| shell.sync_dock(true, cx)));
    cx.run_until_parked();
    let dock = cx.read(|cx| shell.read(cx).dock_window);
    Ok(dock.ok_or("Should open the dock")?)
}

/// Runs the OSD step of the shell's poll loop, and returns the pill's surface.
fn sync_osd(cx: &mut TestAppContext, shell: &Entity<ShellApp>) -> Result<Option<AnyWindowHandle>> {
    cx.update(|cx| shell.update(cx, |shell, cx| shell.sync_osd(Instant::now(), cx)));
    cx.run_until_parked();
    Ok(cx.read(|cx| shell.read(cx).osd.window()))
}

/// A `wpctl` stand-in run through the same bounded runner as the real one.
///
/// Reads report 50%. Each command in `failing` exits 1 and prints
/// `WPCTL_WITHOUT_PIPEWIRE` on stderr instead.
struct FakeWpctl {
    failing: &'static [&'static str],
}

impl crate::services::volume::VolumeBackend for FakeWpctl {
    fn run(&self, args: &[String]) -> crate::Result<String> {
        let command = args.first().map(String::as_str).unwrap_or_default();
        let script = if self.failing.contains(&command) {
            r#"printf '%s\n' "$1" >&2; exit 1"#
        } else {
            "echo 'Volume: 0.50'"
        };
        let args = ["-c", script, "wpctl", WPCTL_WITHOUT_PIPEWIRE].map(str::to_owned);
        crate::services::volume::run_bounded("sh", &args, crate::services::volume::COMMAND_TIMEOUT)
    }
}

/// Starts the volume worker the way startup does, against a fake `wpctl`.
fn start_volume_worker(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    wpctl: FakeWpctl,
) -> Result<()> {
    use crate::services::volume_worker::{VolumeCommand, VolumeWorker};

    let worker = VolumeWorker::spawn_with(std::sync::Arc::new(wpctl))?;
    worker.cmd_tx.send(VolumeCommand::Read)?;
    cx.update(|cx| shell.update(cx, |shell, _| shell.volume_worker = Some(worker)));
    Ok(())
}

/// Applies volume worker results until `done` holds.
fn poll_volume_until(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    done: impl Fn(&ShellApp) -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let finished = cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.poll_volume_results(cx);
                done(shell)
            })
        });
        if finished {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("the volume worker did not publish the expected result".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn shows_wpctl_stderr(text: &str) -> bool {
    text.contains("rtkit_get_bus") || text.contains("Could not connect to PipeWire")
}

/// The associations of a desktop with two PDF viewers and no text editor.
fn desktop_defaults() -> FakeBackend {
    FakeBackend::default()
        .with_applications("application/pdf", &["old.desktop", "papers.desktop"])
        .with_applications("x-scheme-handler/https", &["browser.desktop"])
        .with_applications("x-scheme-handler/mailto", &["mail.desktop"])
        .with_applications("inode/directory", &["files.desktop"])
}

fn open_settings_panel(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<Entity<SettingsPanel>> {
    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    let panel = cx.read(|cx| shell.read(cx).settings_entity.clone());
    Ok(panel.ok_or("Should have the Settings panel")?)
}

/// Opens Settings on the Default Apps page, with a hand-run worker on
/// `backend` in place of the GIO worker.
fn open_default_apps(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    backend: FakeBackend,
) -> Result<(Entity<DefaultAppsPage>, ManualWorker)> {
    let panel = open_settings_panel(cx, shell)?;
    let page = cx.read(|cx| panel.read(cx).default_apps.clone());
    let (worker, channels) = ManualWorker::new(backend);
    cx.update(|cx| page.update(cx, |page, cx| page.connect(channels, cx)));
    cx.update(|cx| panel.update(cx, |panel, cx| panel.open_default_apps(cx)));
    Ok((page, worker))
}

/// Lets the worker answer what the page asked, and returns the rows the page
/// shows afterwards.
fn answered_default_app_rows(
    cx: &mut TestAppContext,
    page: &Entity<DefaultAppsPage>,
    worker: &ManualWorker,
) -> Result<Vec<Row>> {
    worker.answer_requests()?;
    cx.run_until_parked();
    Ok(cx.read(|cx| page.read(cx).rows(cx)))
}

fn default_app_row(rows: &[Row], category: Category) -> Result<&Row> {
    Ok(rows
        .iter()
        .find(|row| row.category == category)
        .ok_or("Should list the category")?)
}

/// Turns the wheel over the middle of the window until the control drawn
/// with this id is there, or the page ends.
fn scroll_to_control(cx: &mut gpui_kit::VisualTestContext, id: &'static str) -> Result<()> {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .ok_or_else(|| format!("Should draw the control {id}"))?;
    let viewport = cx.update(|window, _| window.viewport_size());
    let middle = gpui_kit::point(viewport.width / 2., viewport.height / 2.);
    cx.simulate_event(gpui_kit::ScrollEvent {
        position: middle,
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), middle.y - bounds.center().y)),
        ..Default::default()
    });
    cx.run_until_parked();
    Ok(())
}

/// Gives Settings a hand-run folder chooser on `portal` in place of the
/// desktop portal's worker.
fn connect_folder_chooser(
    cx: &mut TestAppContext,
    panel: &Entity<settings::SettingsPanel>,
    portal: file_chooser::fake::FakeBackend,
) -> file_chooser::fake::ManualWorker {
    let (worker, channels) = file_chooser::fake::ManualWorker::new(portal);
    cx.update(|cx| panel.update(cx, |panel, cx| panel.connect_folder_chooser(channels, cx)));
    worker
}

/// A frost panel window with nothing inside.
struct EmptyPanel {
    motion: emerge::Emerge,
    tokens: Tokens,
}

impl Render for EmptyPanel {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.panel(window, &self.tokens, gpui_kit::div())
    }
}

/// A plain window standing in for a shell surface that needs a compositor.
struct BlankPane;

impl Render for BlankPane {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::div()
    }
}

// endregion: --- Test Support
