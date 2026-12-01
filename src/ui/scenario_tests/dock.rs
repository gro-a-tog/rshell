//! Scenarios of the dock.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use std::time::Duration;

use gpui_kit::{AnyWindowHandle, Bounds, TestAppContext, prelude::*, px, size};

use super::support::{
    connect_with_windows, create_shell, move_pointer_away, open_dock, remove_scenario_files,
    rest_pointer_on, run_scenario, scenario_path, shown_tooltip,
};
use crate::theme::{MaterialType, materials};
use crate::ui::{dock, tooltip};

#[gpui_kit::test]
fn test_ui_dock_tooltip_is_drawn_whole_on_its_own_surface_over_the_dock(cx: &mut TestAppContext) {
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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn test_ui_dock_sync_dock_is_utility_glass_and_frost_only_with_edge_reveal(
    cx: &mut TestAppContext,
) {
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
        assert_eq!(ink, materials::to_rgba(tokens.utility.text));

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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn test_ui_dock_edge_reveal_hides_after_the_pointer_leaves_and_stays_while_it_rests(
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
