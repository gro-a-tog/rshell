//! Scenarios of clipboard history.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use gpui_kit::TestAppContext;

use super::support::{create_shell, press_key, remove_scenario_files, run_scenario, scenario_path};
use crate::ui::clipboard::ClipboardHistoryWindow;

#[gpui_kit::test]
fn test_ui_clipboard_toggle_clipboard_history_bar_window_retracts_on_escape(
    cx: &mut TestAppContext,
) {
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
fn test_ui_clipboard_toggle_clipboard_history_tab_reaches_the_button_and_enter_activates_each_stop(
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
fn test_ui_clipboard_toggle_clipboard_history_tab_and_arrows_scroll_the_entry_into_view(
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
