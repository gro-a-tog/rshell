//! Scenarios of Settings and its Default apps page.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui_kit::{TestAppContext, px};

use super::support::{
    answered_default_app_rows, apply_settings, click_control, connect_folder_chooser, create_shell,
    default_app_row, desktop_defaults, open_default_apps, open_settings, open_settings_panel,
    press_key, remove_scenario_files, run_scenario, scenario_path, scroll_to_control, sync_osd,
    wait_for_wallpaper_result,
};
use crate::services::command_server::CommandServer;
use crate::services::default_apps::Category;
use crate::services::default_apps::fake::GIO_STDERR;
use crate::services::file_chooser;
use crate::services::shell_config::{ClockFormat, ConfigResult, Knob};
use crate::theme::{ControlState, MaterialType, controls, materials};
use crate::ui::osd;
use crate::ui::osd::Mishap;

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
fn test_ui_settings_toggle_settings_open_close_and_apply_round_trip(cx: &mut TestAppContext) {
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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
fn test_ui_settings_toggle_settings_tuning_knobs_apply_to_the_tokens_and_save(
    cx: &mut TestAppContext,
) {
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
fn test_ui_settings_toggle_settings_click_and_key_press_each_flip_a_toggle_and_the_setting_changes(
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
fn test_ui_settings_toggle_settings_choosing_a_segment_changes_the_setting(
    cx: &mut TestAppContext,
) {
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
fn test_ui_settings_toggle_settings_selected_tab_and_focused_control_draw_different_signals(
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
fn test_ui_settings_toggle_settings_stale_child_window_request_is_cancelled(
    cx: &mut TestAppContext,
) {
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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
fn test_ui_settings_toggle_settings_teardown_closes_windows_and_releases_command_socket(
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
fn test_ui_settings_open_default_apps_lists_five_categories_with_current_defaults(
    cx: &mut TestAppContext,
) {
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
fn test_ui_settings_choose_default_app_sends_change_and_shows_confirmed_default(
    cx: &mut TestAppContext,
) {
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
fn test_ui_settings_choose_default_app_failed_change_shows_failure_and_keeps_old_default(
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
fn test_ui_settings_open_default_apps_missing_gio_is_unavailable_without_command_output(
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
fn test_ui_settings_open_default_apps_offline_shell_starts_no_worker_and_is_unavailable(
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
fn test_ui_settings_toggle_settings_browse_sends_one_request_and_the_chosen_folder_fills_the_field(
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
fn test_ui_settings_apply_slideshow_missing_folder_fails_when_the_worker_answers(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-slideshow-missing-folder");
        let shell = create_shell(cx, &config_path)?;
        let (menu, panel) = open_settings(cx, &shell)?;
        let mut menu = gpui_kit::VisualTestContext::from_window(menu, cx);
        let portal = file_chooser::fake::FakeBackend::default().with_reply(
            file_chooser::RESPONSE_CHOSEN,
            &["file:///definitely/missing/rshell-slideshow"],
        );
        let worker = connect_folder_chooser(&mut menu, &panel, portal);
        scroll_to_control(&mut menu, "browse-slideshow")?;
        click_control(&mut menu, "browse-slideshow")?;
        worker.answer_requests()?;
        let status = |cx: &mut gpui_kit::VisualTestContext| {
            cx.read(|cx| {
                let panel = panel.read(cx);
                (panel.status.clone(), panel.pending)
            })
        };
        scroll_to_control(&mut menu, "apply-slideshow")?;

        // -- Exec
        click_control(&mut menu, "apply-slideshow")?;

        // -- Check
        // The click hands the folder to the wallpaper worker and does not
        // look at it.
        assert_eq!(status(&mut menu), (Some("Applying...".to_owned()), true));

        // -- Exec
        let result = wait_for_wallpaper_result(&mut menu, &shell)?;
        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(result, cx)));

        // -- Check
        // The worker's answer is the sentence Settings showed for a missing
        // folder when the click looked for it.
        let sentence = "folder does not exist: /definitely/missing/rshell-slideshow";
        assert_eq!(
            status(&mut menu),
            (Some(format!("Error: {sentence}")), false)
        );
        let recorded = menu.read(|cx| {
            shell
                .read(cx)
                .failure_history
                .entries()
                .map(|report| report.message.to_string())
                .collect::<Vec<_>>()
        });
        assert_eq!(recorded, [sentence]);

        menu.update(|_, cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_settings_toggle_settings_browse_click_outside_while_the_chooser_is_open_leaves_settings_open(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-browse-click");
        let shell = create_shell(cx, &config_path)?;
        let (handle, panel) = open_settings(cx, &shell)?;
        let system_menu = handle
            .downcast::<crate::ui::system_menu::SystemMenu>()
            .ok_or("Should hold the system menu")?;
        let mut menu = gpui_kit::VisualTestContext::from_window(handle, cx);
        let portal = file_chooser::fake::FakeBackend::default().with_reply(
            file_chooser::RESPONSE_CHOSEN,
            &["file:///srv/wall%20papers"],
        );
        let worker = connect_folder_chooser(&mut menu, &panel, portal.clone());
        // A press on the click target that lies behind the menu, which is
        // where a click on the chooser's window lands while the target is
        // there.
        let click_outside = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| shell.update(cx, |shell, cx| shell.outside_click(handle, cx)));
            cx.run_until_parked();
        };
        let closing = |cx: &mut gpui_kit::VisualTestContext| -> Result<bool> {
            cx.read(|cx| {
                Ok(shell.read(cx).system_menu_window.is_none()
                    || system_menu.read(cx)?.retracting())
            })
        };
        scroll_to_control(&mut menu, "browse-slideshow")?;

        // -- Exec
        click_control(&mut menu, "browse-slideshow")?;
        click_outside(&mut menu);

        // -- Check
        // The menu takes no click outside it while the chooser is open, and
        // it stays open with Settings on it.
        assert_eq!(menu.read(|cx| shell.read(cx).chooser_host), Some(handle));
        assert!(!closing(&mut menu)?);
        assert!(menu.read(|cx| shell.read(cx).settings_entity.is_some()));
        // So the chosen folder fills the field.
        worker.answer_requests()?;
        menu.run_until_parked();
        assert_eq!(
            menu.read(|cx| panel.read(cx).slideshow_folder(cx)),
            "/srv/wall papers"
        );

        // -- Exec & Check
        // The chooser is gone, and a click outside closes the menu again.
        assert_eq!(menu.read(|cx| shell.read(cx).chooser_host), None);
        click_outside(&mut menu);
        assert!(closing(&mut menu)?);

        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_system_menu(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_settings_toggle_settings_closing_settings_closes_the_open_chooser_and_fills_nothing_later(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("settings-browse-close");
        let shell = create_shell(cx, &config_path)?;
        let portal = file_chooser::fake::FakeBackend::default().with_reply(
            file_chooser::RESPONSE_CHOSEN,
            &["file:///srv/wall%20papers"],
        );
        // Opens Settings and clicks Browse, which leaves the chooser open
        // until the worker runs.
        let browse = |cx: &mut TestAppContext| -> Result<_> {
            let (handle, panel) = open_settings(cx, &shell)?;
            let mut menu = gpui_kit::VisualTestContext::from_window(handle, cx);
            let worker = connect_folder_chooser(&mut menu, &panel, portal.clone());
            scroll_to_control(&mut menu, "browse-slideshow")?;
            click_control(&mut menu, "browse-slideshow")?;
            assert_eq!(cx.read(|cx| shell.read(cx).chooser_host), Some(handle));
            Ok((handle, panel.downgrade(), worker))
        };

        // -- Exec
        // `rshell settings` closes Settings, as Escape and its close button
        // do.
        let (_, panel, worker) = browse(cx)?;
        let reply = cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
        cx.run_until_parked();
        worker.answer_requests()?;
        cx.run_until_parked();

        // -- Check
        assert_eq!(reply, "closed");
        // The panel is gone, and its chooser was closed instead of answered.
        assert!(panel.upgrade().is_none());
        assert_eq!(portal.closed(), 1);
        assert_eq!(cx.read(|cx| shell.read(cx).chooser_host), None);
        // Nothing was filled, and nothing was reported.
        let (_, reopened) = open_settings(cx, &shell)?;
        assert_eq!(cx.read(|cx| reopened.read(cx).slideshow_folder(cx)), "");
        assert_eq!(sync_osd(cx, &shell)?, None);
        drop(reopened);
        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_system_menu(cx)));
        cx.run_until_parked();

        // -- Exec & Check
        // Leaving the Settings page closes the chooser too, and the menu,
        // which stays open, takes clicks outside it again.
        let (handle, panel, worker) = browse(cx)?;
        let system_menu = handle
            .downcast::<crate::ui::system_menu::SystemMenu>()
            .ok_or("Should hold the system menu")?;
        cx.update(|cx| {
            system_menu.update(cx, |menu, window, cx| menu.back_to_controls(window, cx))
        })?;
        cx.run_until_parked();
        worker.answer_requests()?;
        cx.run_until_parked();
        assert!(panel.upgrade().is_none());
        assert_eq!(portal.closed(), 2);
        cx.read(|cx| {
            let shell = shell.read(cx);
            assert_eq!(shell.system_menu_window, Some(handle));
            assert_eq!(shell.chooser_host, None);
        });

        cx.update(|cx| shell.update(cx, |shell, cx| shell.close_system_menu(cx)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_settings_toggle_settings_browse_without_a_portal_tells_the_person_to_type_the_path(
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
fn test_ui_settings_toggle_settings_browse_offline_shell_starts_no_worker_and_shows_the_sentence(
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
fn test_ui_settings_toggle_settings_tab_scrolls_the_control_it_reaches_into_view(
    cx: &mut TestAppContext,
) {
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
fn test_ui_settings_toggle_settings_focused_droplet_draws_two_rings_and_other_controls_one(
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
fn test_ui_settings_toggle_settings_night_light_failure_shows_a_sentence_and_logs_the_raw_error(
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
