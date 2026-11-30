//! Scenarios of the bar.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use gpui_kit::{AnyWindowHandle, TestAppContext, WindowOptions, prelude::*};

use super::support::{BlankPane, create_shell, remove_scenario_files, run_scenario, scenario_path};

#[gpui_kit::test]
fn test_ui_bar_render_bar_hides_under_workspace_drag_pane_until_it_closes(cx: &mut TestAppContext) {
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
