//! Scenarios of the tooltip surface.

use std::time::Duration;

use gpui_kit::{Bounds, Context, MouseButton, TestAppContext, prelude::*, px, size};

use super::support::{
    create_shell, move_pointer_away, open_bar, remove_scenario_files, rest_pointer_on,
    run_scenario, scenario_path, shown_tooltip,
};
use crate::ui::shell::ShellApp;
use crate::ui::{bar, tooltip};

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
