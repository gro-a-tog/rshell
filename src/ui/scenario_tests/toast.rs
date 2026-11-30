//! Scenarios of the notification toast.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use gpui_kit::{Bounds, TestAppContext, prelude::*, px, size};

use super::support::{
    assert_toast_hidden_and_history_kept, click_toast_body, connect_with_windows, create_shell,
    post_notification, remove_scenario_files, run_scenario, scenario_path,
};
use crate::domain::{Notification, NotificationId};
use crate::ui::{bar, toast};

#[gpui_kit::test]
fn test_ui_toast_activate_notification_toast_click_focuses_the_matched_sender(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("toast-matched");
        let shell = create_shell(cx, &config_path)?;
        let queue = connect_with_windows(
            cx,
            &shell,
            &[("0x1", "org.test.Editor"), ("0x2", "org.test.Other")],
        );
        let id = NotificationId::new("Editor", 1);
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(id.clone(), "Editor", "Saved", "notes.txt")
                .with_desktop_entry("org.test.Editor.desktop"),
        )?;

        // -- Exec
        click_toast_body(cx, toast)?;

        // -- Check
        assert_eq!(queue.take_window_activations(), ["0x1"]);
        assert_toast_hidden_and_history_kept(cx, &shell, &id)?;

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_toast_activate_notification_toast_click_hides_an_unmatched_toast(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("toast-unmatched");
        let shell = create_shell(cx, &config_path)?;
        let queue = connect_with_windows(cx, &shell, &[("0x1", "org.test.Editor")]);
        let id = NotificationId::new("Mailer", 1);
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(id.clone(), "Mailer", "New mail", "")
                .with_desktop_entry("org.test.Mailer"),
        )?;

        // -- Exec
        click_toast_body(cx, toast)?;

        // -- Check
        assert!(queue.take_window_activations().is_empty());
        assert_toast_hidden_and_history_kept(cx, &shell, &id)?;

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_toast_sync_notification_toast_card_keeps_its_size_on_a_surface_with_shadow_room(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("toast-depth");
        let shell = create_shell(cx, &config_path)?;
        connect_with_windows(cx, &shell, &[]);

        // -- Exec
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(NotificationId::new("Editor", 1), "Editor", "Saved", ""),
        )?;

        // -- Check
        let (surface, card) = cx.update_window(toast, |view, window, cx| -> Result<_> {
            let view = view
                .downcast::<toast::ToastView>()
                .map_err(|_| "Should hold the toast")?;
            Ok((window.bounds(), view.read(cx).card()))
        })??;
        // The card is still 352 by 132, 12 px from the right edge of the
        // 1920 px output and 8 px under the bar. Its surface adds 32 px on
        // the left, the 12 px to the output's edge on the right, 20 px
        // above, and 44 px below, and takes input only on the card.
        assert_eq!(
            card,
            Some(Bounds::new(
                gpui_kit::point(px(32.), px(20.)),
                size(px(352.), px(132.))
            ))
        );
        assert_eq!(
            surface,
            Bounds::new(
                gpui_kit::point(px(1920. - 12. - 352. - 32.), px(bar::BAR_HEIGHT + 8. - 20.)),
                size(px(396.), px(196.))
            )
        );

        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_toast_sync_notification_toast_long_body_is_clamped_to_two_lines_with_an_ellipsis(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("toast-ellipsis");
        let shell = create_shell(cx, &config_path)?;
        connect_with_windows(cx, &shell, &[]);
        let body = "Did you see the new dock? The icons look much calmer now, but the toast \
                    still feels heavy and the body runs on for far longer than two lines hold.";

        let body_bounds = |cx: &mut TestAppContext, toast| {
            gpui_kit::VisualTestContext::from_window(toast, cx)
                .debug_bounds("notification-toast-body")
                .ok_or("Should draw the body")
        };

        // -- Exec
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(NotificationId::new("Messages", 1), "Messages", "Ana", "Hi"),
        )?;
        let line = body_bounds(cx, toast)?;
        let toast = post_notification(
            cx,
            &shell,
            Notification::new(NotificationId::new("Messages", 2), "Messages", "Ana", body),
        )?;

        // -- Check
        // The body keeps to two lines, and the card keeps its size.
        let drawn = body_bounds(cx, toast)?;
        assert_eq!(drawn.size.height, line.size.height * 2.);
        let card = cx.update_window(toast, |view, _, cx| -> Result<_> {
            let view = view
                .downcast::<toast::ToastView>()
                .map_err(|_| "Should hold the toast")?;
            Ok(view.read(cx).card())
        })??;
        let card = card.ok_or("Should have placed the card")?;
        assert_eq!(card.size, size(px(352.), px(132.)));
        assert!(drawn.bottom() <= card.bottom());
        remove_scenario_files(&config_path);

        Ok(())
    });
}
