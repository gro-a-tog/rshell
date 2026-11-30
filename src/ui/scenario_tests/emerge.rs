//! Scenarios of the frost panel and its motion.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use gpui_kit::{
    AnyWindowHandle, Bounds, TestAppContext, WindowBounds, WindowOptions, prelude::*, px, size,
};

use super::support::{
    EmptyPanel, create_shell, draw_retracted_menu, remove_scenario_files, run_scenario,
    scenario_path,
};
use crate::theme::Tokens;
use crate::ui::{emerge, system_menu};

#[gpui_kit::test]
fn test_ui_emerge_finish_popup_removes_the_retracted_menu_after_its_last_frame(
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
fn test_ui_emerge_finish_popup_menu_reopened_before_its_removal_stays_open(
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
fn test_ui_emerge_panel_configured_larger_shrinks_surface_to_panel(cx: &mut TestAppContext) {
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
                None,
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
