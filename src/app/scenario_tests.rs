//! Offline application scenarios.
//!
//! These tests exercise the production shell state, Settings workflow, local
//! command socket, and notification history without a compositor or session
//! bus. Live compositor acceptance remains a separate gate.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui_kit::{AppContext, Entity, TestAppContext};

use super::*;
use crate::domain::{Notification, NotificationId, Urgency};
use crate::services::command_server::{CommandMessage, CommandServer, connect_and_send_at};
use crate::services::shell_config::ConfigResult;
use crate::services::state_sync::ConnectionStatus;

fn scenario_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "rshell-scenario-{}-{name}.json",
        std::process::id()
    ))
}

fn create_shell(cx: &TestAppContext, config_path: &Path) -> Entity<ShellApp> {
    cx.update(|cx| cx.new(|cx| ShellApp::new_for_test(cx, config_path.to_path_buf())))
}

fn remove_scenario_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("json.tmp"));
}

#[gpui_kit::test]
fn ipc_failure_feedback_expires_and_keeps_diagnostics(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("ipc-feedback");
    let shell = create_shell(cx, &config_path);
    cx.update(|cx| {
        shell.update(cx, |shell, _| {
            let workspace = crate::domain::WorkspaceId::new(1);
            shell.coordinator.record_failure(
                crate::domain::Action::FocusWorkspace(workspace),
                "protocol error",
            );
            shell.record_last_coordinator_failure();
            assert_eq!(shell.command_error(), Some("protocol error"));
            assert_eq!(shell.failed_workspace(), Some(workspace));
            shell.command_feedback_until = Some(std::time::Instant::now());
            assert_eq!(shell.command_error(), None);
            assert_eq!(shell.failed_workspace(), None);
            assert_eq!(shell.coordinator.last_error(), Some("protocol error"));
        })
    });
    remove_scenario_files(&config_path);
}

#[gpui_kit::test]
fn startup_without_a_compositor_stays_fail_closed(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("startup");
    let shell = create_shell(cx, &config_path);

    cx.update(|cx| {
        shell.update(cx, |shell, _cx| {
            assert_eq!(shell.status(), &ConnectionStatus::Connecting);
            assert!(shell.capture_controller.is_none());
            assert!(shell.overview_panel.is_none());
            assert!(!shell.clipboard_history_enabled());
        });
    });

    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.handle_update(
                SessionUpdate::Disconnected {
                    session: 0,
                    reason: "HYPRLAND_INSTANCE_SIGNATURE is not set".to_owned(),
                    retrying: false,
                },
                cx,
            );
        });
        let shell = shell.read(cx);
        assert_eq!(
            shell.status(),
            &ConnectionStatus::Unavailable {
                reason: "HYPRLAND_INSTANCE_SIGNATURE is not set".to_owned(),
                retrying: false,
            }
        );
        assert!(shell.capture_controller.is_none());
        assert!(shell.overview_panel.is_none());
    });

    remove_scenario_files(&config_path);
}

#[gpui_kit::test]
fn settings_open_close_and_apply_round_trip(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("settings");
    let shell = create_shell(cx, &config_path);

    let opened = cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    assert_eq!(opened, "opened");
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert!(shell.settings_window.is_some());
        assert!(shell.settings_entity.is_some());
    });

    let panel = cx.read(|cx| shell.read(cx).settings_entity.clone());
    let panel = panel.expect("the Settings panel should exist");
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
            Some(ConfigResult::Rejected(message)) => panic!("Settings were rejected: {message}"),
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
    let saved = crate::services::shell_config::load_from_path(&config_path)
        .expect("the accepted Settings should be saved");
    assert!(saved.appearance.high_contrast);

    let closed = cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    assert_eq!(closed, "closed");
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert!(shell.settings_window.is_none());
        assert!(shell.settings_entity.is_none());
    });

    remove_scenario_files(&config_path);
}

#[gpui_kit::test]
fn externally_closed_settings_and_diagnostics_can_reopen(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("external-popup-close");
    let shell = create_shell(cx, &config_path);
    cx.update(|cx| shell.update(cx, |_, cx| ShellApp::observe_popup_closes(cx)));

    for _ in 0..2 {
        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                assert_eq!(shell.toggle_settings(cx), "opened");
                shell.toggle_diagnostics(cx);
            })
        });
        cx.update(|cx| {
            let state = shell.read(cx);
            let windows = [
                state.settings_window.unwrap(),
                state.diagnostics_window.unwrap(),
            ];
            for window in windows {
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .unwrap();
            }
        });
        cx.read(|cx| {
            let state = shell.read(cx);
            assert!(state.settings_window.is_none());
            assert!(state.diagnostics_window.is_none());
            assert!(state.settings_entity.is_none());
            assert!(state.diagnostics_entity.is_none());
        });
    }
}

#[gpui_kit::test]
fn diagnostics_reports_brightness_for_the_correct_output(cx: &mut TestAppContext) {
    use crate::services::diagnostics::Availability;

    cx.update(gpui_kit::init);
    let shell = create_shell(cx, &scenario_path("output-brightness"));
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
}

#[gpui_kit::test]
fn cli_dispatches_ping_and_settings_through_the_local_socket(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("cli");
    let shell = create_shell(cx, &config_path);

    let ping_dir =
        std::env::temp_dir().join(format!("rshell-scenario-ping-{}", std::process::id()));
    let ping_path = ping_dir.join("ping.sock");
    let (ping_tx, _ping_rx) = async_channel::bounded(1);
    let ping_server = CommandServer::bind_at(ping_path.clone()).expect("bind the ping server");
    let ping_thread = std::thread::spawn(move || {
        ping_server
            .accept_one_with_dispatch(&ping_tx)
            .expect("serve the ping request");
    });
    let ping = connect_and_send_at(&ping_path, &CommandMessage::new(1, b"ping"))
        .expect("send the ping request");
    assert_eq!(ping.payload, b"pong");
    ping_thread.join().expect("join the ping server");
    assert!(!ping_path.exists());

    let settings_dir =
        std::env::temp_dir().join(format!("rshell-scenario-settings-{}", std::process::id()));
    let settings_path = settings_dir.join("settings.sock");
    let (dispatch_tx, dispatch_rx) = async_channel::bounded(1);
    let settings_server =
        CommandServer::bind_at(settings_path.clone()).expect("bind the Settings server");
    let settings_thread = std::thread::spawn(move || {
        settings_server
            .accept_one_with_dispatch(&dispatch_tx)
            .expect("serve the Settings request");
    });
    let client_path = settings_path.clone();
    let client = std::thread::spawn(move || {
        connect_and_send_at(&client_path, &CommandMessage::new(1, b"settings"))
            .expect("send the Settings request")
    });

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

    let response = client.join().expect("join the CLI client");
    assert_eq!(response.payload, b"opened");
    settings_thread.join().expect("join the Settings server");
    assert!(!settings_path.exists());
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert!(shell.settings_window.is_some());
        assert!(shell.settings_entity.is_some());
    });

    let closed = cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    assert_eq!(closed, "closed");

    let _ = std::fs::remove_dir_all(ping_dir);
    let _ = std::fs::remove_dir_all(settings_dir);
    remove_scenario_files(&config_path);
}

#[gpui_kit::test]
fn notification_history_survives_window_close_and_reopen(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("notifications");
    let shell = create_shell(cx, &config_path);
    let id = NotificationId::new("scenario-app", 1);

    cx.update(|cx| {
        shell.update(cx, |shell, _cx| {
            let mut coordinator = shell.notification_coordinator.lock().unwrap();
            coordinator.receive_confirmed(
                id.clone(),
                Notification::new(
                    id.clone(),
                    "Scenario App",
                    "Build finished",
                    "The offline scenario completed.",
                    Urgency::Normal,
                ),
            );
        });
        assert_eq!(shell.read(cx).notification_unread_count(), 1);
    });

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

    cx.update(|cx| {
        shell.update(cx, |shell, _cx| {
            let mut coordinator = shell.notification_coordinator.lock().unwrap();
            coordinator.state_mut().mark_all_read();
            assert!(coordinator.state_mut().close(
                &id,
                crate::services::notification_state::CloseReason::DismissedByUser
            ));
        });
        assert_eq!(shell.read(cx).notification_unread_count(), 0);
    });

    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
    remove_scenario_files(&config_path);
}

#[gpui_kit::test]
fn a_stale_child_window_request_is_cancelled(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("stale-window");
    let shell = create_shell(cx, &config_path);

    let (first, second) = cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            let first = shell.toggle_settings(cx);
            let second = shell.toggle_settings(cx);
            (first, second)
        })
    });
    assert_eq!(first, "opened");
    assert_eq!(second, "closed");
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert!(shell.settings_window.is_none());
        assert!(shell.settings_entity.is_none());
        assert!(shell.settings_window_request.is_none());
    });

    remove_scenario_files(&config_path);
}

#[gpui_kit::test]
fn shell_child_windows_open_and_close_without_nested_reads(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("child-windows");
    let shell = create_shell(cx, &config_path);
    let (launcher_reply, launcher_result) = mpsc::channel();

    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.shell_config.shell.clipboard_history = true;
            shell.toggle_settings(cx);
            shell.toggle_diagnostics(cx);
            shell.dispatch_command_request("launcher", launcher_reply, cx);
            shell.toggle_clipboard_history(None, cx);
            shell.open_overview_panel(cx, None);
        });
    });
    assert_eq!(launcher_result.try_recv().unwrap(), "opened");
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert!(shell.settings_window.is_some());
        assert!(shell.settings_entity.is_some());
        assert!(shell.diagnostics_window.is_some());
        assert!(shell.diagnostics_entity.is_some());
        assert!(shell.launcher_window.is_some());
        assert!(shell.launcher_entity.is_some());
        assert!(shell.clipboard_window.is_some());
        assert!(shell.clipboard_entity.is_some());
        assert!(shell.overview_panel.is_some());
        assert!(shell.overview.state().is_visible());
    });

    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.dismiss_popup(shell.settings_window.unwrap(), cx);
            shell.dismiss_popup(shell.diagnostics_window.unwrap(), cx);
            shell.toggle_launcher(None, cx);
            shell.toggle_clipboard_history(None, cx);
            shell.toggle_overview(None, cx);
        });
    });
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert!(shell.settings_window.is_none());
        assert!(shell.settings_entity.is_none());
        assert!(shell.diagnostics_window.is_none());
        assert!(shell.diagnostics_entity.is_none());
        assert!(shell.launcher_window.is_none());
        assert!(shell.launcher_entity.is_none());
        assert!(shell.clipboard_window.is_none());
        assert!(shell.clipboard_entity.is_none());
        assert!(shell.overview_panel.is_none());
        assert!(!shell.overview.state().is_visible());
    });

    remove_scenario_files(&config_path);
}

#[gpui_kit::test]
fn teardown_closes_windows_and_releases_the_command_socket(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let config_path = scenario_path("teardown");
    let shell = create_shell(cx, &config_path);

    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert!(shell.settings_window.is_some());
        assert!(shell.system_menu_window.is_some());
    });

    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_system_menu(None, cx)));
    cx.update(|cx| {
        let shell = shell.read(cx);
        assert!(shell.settings_window.is_none());
        assert!(shell.settings_entity.is_none());
        assert!(shell.system_menu_window.is_none());
    });

    let socket_dir =
        std::env::temp_dir().join(format!("rshell-scenario-teardown-{}", std::process::id()));
    let socket_path = socket_dir.join("rshell.sock");
    let (_dispatch_tx, _dispatch_rx) = mpsc::channel::<(String, mpsc::Sender<String>)>();
    let server = CommandServer::bind_at(socket_path.clone()).expect("bind the command server");
    assert!(socket_path.exists());
    drop(server);
    assert!(!socket_path.exists());

    let _ = std::fs::remove_dir_all(socket_dir);
    remove_scenario_files(&config_path);
}
