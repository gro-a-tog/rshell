//! Scenarios of the launcher.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use std::path::Path;
use std::time::{Duration, Instant};

use gpui_kit::{TestAppContext, prelude::*};

use super::support::{
    create_shell, open_launcher, press_key, remove_scenario_files, run_scenario, scenario_path,
};
use crate::services::app_launcher::LauncherCommand;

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
