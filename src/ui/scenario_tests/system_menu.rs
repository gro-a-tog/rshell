//! Scenarios of the system menu.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use gpui_kit::{
    AnyWindowHandle, Bounds, MouseButton, TestAppContext, WindowOptions, prelude::*, px, size,
};

use super::support::{
    BlankPane, connect_with_windows, create_shell, remove_scenario_files, run_scenario,
    scenario_path,
};
use crate::domain::{Notification, NotificationId};
use crate::theme::Tokens;
use crate::ui::shell::ShellApp;
use crate::ui::{emerge, system_menu};

#[gpui_kit::test]
fn test_ui_system_menu_toggle_system_menu_settings_and_information_share_menu_and_survive_reopening(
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
fn test_ui_system_menu_toggle_system_menu_pages_and_clipboard_history_stay_on_the_menu_surface(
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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
fn test_ui_system_menu_toggle_system_menu_notification_history_survives_close_and_reopen(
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
fn test_ui_system_menu_toggle_system_menu_from_the_bar_is_a_card_with_a_nub_on_a_surface_with_shadow_room(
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
