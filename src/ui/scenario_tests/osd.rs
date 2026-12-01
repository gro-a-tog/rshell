//! Scenarios of the OSD pill.

use std::time::Duration;

use gpui_kit::{TestAppContext, prelude::*, px, size};

use super::support::{
    DARK_WALLPAPER, FakeWpctl, LIGHT_WALLPAPER, bar_layout, create_shell, open_bar,
    poll_volume_until, remove_scenario_files, report_layers, run_scenario, scenario_path,
    settled_tokens, show_wallpaper, shows_wpctl_stderr, start_volume_worker, sync_osd,
};
use crate::services::hyprland::Blur;
use crate::services::output_router::Area;
use crate::ui::osd;
use crate::ui::shell::ShellApp;

#[gpui_kit::test]
fn test_ui_osd_failed_volume_change_shows_sentence_in_pill_and_keeps_bar_layout(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-volume-failed");
        let shell = create_shell(cx, &config_path)?;
        let bar = open_bar(cx, &shell)?;
        start_volume_worker(
            cx,
            &shell,
            FakeWpctl {
                failing: &["set-volume"],
            },
        )?;
        let volume = |shell: &ShellApp| shell.device_state().volumes().next().map(|v| v.volume);
        poll_volume_until(cx, &shell, |shell| volume(shell) == Some(50))?;
        let layout_before = bar_layout(cx, bar)?;
        assert_eq!(cx.read(|cx| shell.read(cx).osd.window()), None);

        // -- Exec
        cx.update(|cx| shell.update(cx, |shell, _| shell.adjust_volume(5)));
        poll_volume_until(cx, &shell, |shell| shell.osd.notice().is_some())?;
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Check
        let drawn = osd::drawn(pill, cx)?;
        assert_eq!(drawn.text, "Couldn't change the volume");
        assert!(drawn.failure, "a failure is drawn in the danger tone");
        assert!(!shows_wpctl_stderr(&drawn.text), "{:?}", drawn.text);
        assert_eq!(bar_layout(cx, bar)?, layout_before);
        // The raw error is in Diagnostics, where the pill's sentence is not.
        let report = cx.read(|cx| shell.read(cx).diagnostics_report());
        assert!(
            report
                .failures
                .iter()
                .any(|failure| shows_wpctl_stderr(&failure.message.to_string())),
            "{:?}",
            report.failures
        );
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_osd_new_notice_replaces_the_old_one_in_the_same_pill(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-replace");
        let shell = create_shell(cx, &config_path)?;
        let bar = open_bar(cx, &shell)?;
        let layout_before = bar_layout(cx, bar)?;

        // -- Exec & Check
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;
        let first = osd::drawn(pill, cx)?;
        assert_eq!(first.text, "Clipboard history cleared");
        assert!(!first.failure);
        assert_eq!(bar_layout(cx, bar)?, layout_before);

        // No compositor is connected, so the layout switch fails.
        cx.update(|cx| shell.update(cx, |shell, _| shell.next_keyboard_layout()));
        let replaced = sync_osd(cx, &shell)?;
        assert_eq!(
            replaced,
            Some(pill),
            "the same surface shows the new notice"
        );
        let second = osd::drawn(pill, cx)?;
        assert_eq!(second.text, "Couldn't switch the keyboard layout");
        assert!(second.failure);
        assert_eq!(bar_layout(cx, bar)?, layout_before);
        // The reason is in Diagnostics, not in the pill.
        let report = cx.read(|cx| shell.read(cx).diagnostics_report());
        let failure = report.failures.first().ok_or("Should record the failure")?;
        assert_eq!(failure.action, "Switch keyboard layout");
        assert_eq!(
            failure.message.to_string(),
            "Keyboard layout requires a Hyprland connection"
        );
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 4")]
fn test_ui_osd_pill_expires_and_closes_its_surface(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-expire");
        let shell = create_shell(cx, &config_path)?;
        let bar = open_bar(cx, &shell)?;
        let layout_before = bar_layout(cx, bar)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;
        let slide = osd::drawn(pill, cx)?.duration;

        // -- Exec
        // The notice lasts as long as an OSD message always has.
        let deadline = cx
            .read(|cx| shell.read(cx).osd.deadline())
            .ok_or("Should have a deadline")?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.sync_osd(deadline, cx)));
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| shell.read(cx).osd.notice().cloned()), None);
        // The pill slides back behind the bar before its surface closes.
        std::thread::sleep(slide + Duration::from_millis(40));
        cx.update(|cx| shell.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();

        // -- Check
        assert_eq!(cx.read(|cx| shell.read(cx).osd.window()), None);
        assert_eq!(bar_layout(cx, bar)?, layout_before);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 4")]
fn test_ui_osd_pill_surface_closes_after_the_frame_that_ends_its_slide(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-close-after-frame");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;
        let slide = osd::drawn(pill, cx)?.duration;
        let deadline = cx
            .read(|cx| shell.read(cx).osd.deadline())
            .ok_or("Should have a deadline")?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.sync_osd(deadline, cx)));
        cx.run_until_parked();

        // -- Exec
        // The pill has slid away, and its window draws the frame that says so.
        std::thread::sleep(slide + Duration::from_millis(40));
        cx.update(|cx| pill.update(cx, |_, window, _| window.refresh()))?;

        // -- Check
        // GPUI updates a window once more after it has drawn it, so that
        // frame leaves the surface in place.
        assert_eq!(cx.read(|cx| shell.read(cx).osd.window()), Some(pill));
        assert!(cx.read(|cx| cx.windows().contains(&pill)));
        // The surface closes once that frame is over.
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| shell.read(cx).osd.window()), None);
        assert!(!cx.read(|cx| cx.windows().contains(&pill)));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_osd_pill_reduced_motion_crossfades_instead_of_sliding(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-reduced-motion");
        let shell = create_shell(cx, &config_path)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Exec & Check
        // By default the pill is halfway out from behind the bar, fully drawn.
        let sliding = osd::drawn(pill, cx)?;
        assert!(sliding.halfway_offset < 0., "{}", sliding.halfway_offset);
        assert_eq!(sliding.halfway_opacity, 1.);

        cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                let mut preferences = shell.tokens.preferences();
                preferences.reduced_motion = true;
                shell.tokens.set_preferences(preferences);
                cx.notify();
            })
        });
        cx.run_until_parked();
        let crossfading = osd::drawn(pill, cx)?;
        assert_eq!(crossfading.halfway_offset, 0., "the pill stays in place");
        assert_eq!(crossfading.halfway_opacity, 0.5);
        assert_eq!(crossfading.duration, Duration::from_millis(120));
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 4")]
fn test_ui_osd_pill_frost_rises_only_as_far_as_what_is_behind_it_needs(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-backdrop");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        let assumed = cx.read(|cx| shell.read(cx).tokens().opacity.frost);
        // The pill's surface starts at the bar's bottom edge.
        let pill = [(osd::NAMESPACE, Area::new(490, 36, 300, 56))];
        let blur = |xray| Blur::Kawase {
            reach: 31,
            xray,
            tone: crate::theme::BlurTone {
                contrast: 1.,
                brightness: 1.,
                vibrancy: 0.,
                noise: 0.,
            },
        };
        let colour = |[red, green, blue]: [u8; 3]| crate::theme::Color::from_rgb(red, green, blue);
        show_wallpaper(cx, &shell, &image_path, LIGHT_WALLPAPER)?;
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Exec & Check
        // Until the compositor reports the pill, it is drawn for the worst case.
        let unreported = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert_eq!(unreported.opacity.frost, assumed);
        // With the blur off, only the wallpaper is behind the pill.
        report_layers(cx, &shell, &[], &pill, Blur::Off);
        let over_light = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert!(over_light.opacity.frost < assumed);
        // The live blur mixes the bar above the pill into what is behind it.
        report_layers(cx, &shell, &[], &pill, blur(false));
        let under_bar = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert_eq!(under_bar.opacity.frost, assumed);
        // An xray blur mixes in only the wallpaper.
        report_layers(cx, &shell, &[], &pill, blur(true));
        let xray = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert_eq!(xray.opacity.frost, over_light.opacity.frost);
        show_wallpaper(cx, &shell, &image_path, DARK_WALLPAPER)?;
        let over_dark = settled_tokens(cx, &shell, osd::NAMESPACE)?;
        assert!(over_light.opacity.frost < over_dark.opacity.frost);
        // A message's ink and a failure's danger ink read in every case.
        for (tokens, behind) in [
            (&over_light, colour(LIGHT_WALLPAPER)),
            (&over_dark, colour(DARK_WALLPAPER)),
            (&under_bar, crate::theme::Color::black()),
            (&under_bar, crate::theme::Color::white()),
        ] {
            // A failure's pill takes the frost raised for the danger ink.
            for (frost, ink) in [
                (tokens.frost.background, tokens.colors.ink),
                (tokens.alert_frost, tokens.colors.danger),
            ] {
                assert_eq!(ink.alpha, 255);
                assert!(ink.contrast_ratio(frost.over(behind)) >= crate::theme::MIN_TEXT_CONTRAST);
            }
        }
        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[gpui_kit::test]
fn test_ui_osd_pill_carries_its_shadow_on_a_surface_with_room_and_blurs_only_the_pill(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("osd-depth");
        let shell = create_shell(cx, &config_path)?;

        // -- Exec
        cx.update(|cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
        let pill = sync_osd(cx, &shell)?.ok_or("Should open the OSD pill")?;

        // -- Check
        let drawn = osd::drawn(pill, cx)?;
        let surface = cx.update_window(pill, |_, window, _| window.bounds().size)?;
        assert_eq!(surface, drawn.surface);
        // The pill is still 40 px tall and 8 px under the bar, where its
        // surface starts. The surface adds 32 px at each side and 44 px
        // below for frost's shadow.
        assert_eq!(drawn.pill.origin, gpui_kit::point(px(32.), px(8.)));
        assert_eq!(drawn.pill.size.height, px(40.));
        assert_eq!(
            surface,
            size(drawn.pill.size.width + px(64.), px(8. + 40. + 44.))
        );
        // The compositor blurs the pill and none of the room around it. The
        // surface takes no pointer input anywhere, as the pill never has.
        let covers = |x: f32, y: f32| {
            drawn.blurred.iter().any(|&(left, top, width, height)| {
                let (x, y) = (x as i32, y as i32);
                x >= left && y >= top && x < left + width && y < top + height
            })
        };
        let middle = f32::from(drawn.pill.center().x);
        assert!(covers(middle, 28.));
        assert!(!covers(16., 28.), "the room beside the pill");
        assert!(!covers(middle, 4.), "the gap under the bar");
        assert!(!covers(middle, 70.), "the room under the pill");
        assert!(!covers(33., 9.), "the pill's rounded end");

        // A failure keeps its danger tone on the same surface.
        cx.update(|cx| shell.update(cx, |shell, _| shell.next_keyboard_layout()));
        assert_eq!(sync_osd(cx, &shell)?, Some(pill));
        let failure = osd::drawn(pill, cx)?;
        assert!(failure.failure);
        assert_eq!(failure.pill.origin, drawn.pill.origin);
        remove_scenario_files(&config_path);

        Ok(())
    });
}
