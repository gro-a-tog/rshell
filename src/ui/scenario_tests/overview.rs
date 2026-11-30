//! Scenarios of the overview.

use gpui_kit::TestAppContext;

use super::support::{
    connect_with_windows, create_shell, press_key, remove_scenario_files, run_scenario,
    scenario_path,
};
use crate::domain::{WindowId, WorkspaceId};

#[gpui_kit::test]
fn test_ui_overview_toggle_overview_tab_reaches_the_last_window_and_enter_activates_it(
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
