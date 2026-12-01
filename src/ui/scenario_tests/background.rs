//! Scenarios of the wallpaper surface.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use gpui_kit::{TestAppContext, px, size};

use super::support::{
    create_shell, remove_scenario_files, run_scenario, scenario_path, wait_for_wallpaper_result,
};
use crate::ui::background::{wallpaper_overscan, wallpaper_size};

#[gpui_kit::test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
fn test_ui_background_show_wallpaper_result_failed_apply_keeps_shown_image(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        use crate::services::diagnostics::Availability;
        use crate::services::wallpaper_runtime::ApplyResult;

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("wallpaper-failure");
        let shell = create_shell(cx, &config_path)?;
        let image_path = config_path.with_extension("png");
        image::RgbImage::from_pixel(3, 2, image::Rgb([200, 40, 40])).save(&image_path)?;
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.apply_wallpaper_static(image_path.to_string_lossy().into_owned())
            })
        });
        let accepted = wait_for_wallpaper_result(cx, &shell)?;
        assert!(matches!(accepted, ApplyResult::Success { .. }));
        cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(accepted, cx)));
        let shown = cx.read(|cx| {
            let shell = shell.read(cx);
            shell
                .background_image
                .as_ref()
                .map(|image| image.render_image.id)
        });
        let shown = shown.ok_or("Should show the accepted wallpaper")?;

        // -- Exec
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.apply_wallpaper_static("/nonexistent/rshell-wallpaper.png".to_owned())
            })
        });
        let failed = wait_for_wallpaper_result(cx, &shell)?;
        assert!(matches!(failed, ApplyResult::Failure(_)));
        cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(failed, cx)));

        // -- Check
        let (image, report) = cx.read(|cx| {
            let shell = shell.read(cx);
            let image = shell
                .background_image
                .as_ref()
                .map(|image| (image.render_image.id, image.width, image.height));
            (image, shell.diagnostics_report())
        });
        let (image_id, width, height) = image.ok_or("Should keep showing a wallpaper")?;
        assert_eq!(image_id, shown);
        assert_eq!((width, height), (3, 2));
        let wallpaper = report
            .features
            .iter()
            .find(|feature| feature.name == "Wallpaper")
            .ok_or("Should report the wallpaper")?;
        assert_eq!(wallpaper.availability, Availability::Ready);
        assert!(wallpaper.detail.starts_with("Image loaded"));
        assert!(
            report
                .failures
                .iter()
                .any(|failure| failure.action == "Apply wallpaper")
        );

        let _ = std::fs::remove_file(&image_path);
        remove_scenario_files(&config_path);

        Ok(())
    });
}

#[test]
fn test_ui_background_wallpaper_overscan_enlarged_image_gets_room_for_its_blended_edges()
-> Result<()> {
    use crate::services::wallpaper::WallpaperFit;

    // -- Setup & Fixtures
    let output = size(px(1280.), px(720.));
    // The fixture of the verification harness.
    let fixture = size(px(64.), px(64.));
    let overscan =
        |fit, output, image| wallpaper_overscan(wallpaper_size(fit, output, image), image);

    // -- Exec & Check
    // Fill draws an image pixel 20 px wide and 11.25 px tall. Half of that,
    // rounded up, and one pixel more is 11 px and 7 px on each side.
    assert_eq!(
        overscan(WallpaperFit::Fill, output, fixture),
        size(px(22.), px(14.))
    );
    // Fit and Cover enlarge both axes alike.
    assert_eq!(
        overscan(WallpaperFit::Fit, output, fixture),
        size(px(14.), px(14.))
    );
    assert_eq!(
        overscan(WallpaperFit::Cover, output, fixture),
        size(px(22.), px(22.))
    );
    // A 1080p image on a 4K output is drawn 2 px for each of its pixels.
    assert_eq!(
        overscan(
            WallpaperFit::Fill,
            size(px(3840.), px(2160.)),
            size(px(1920.), px(1080.))
        ),
        size(px(4.), px(4.))
    );
    // Only the axis that enlarges the image gets room.
    assert_eq!(
        overscan(WallpaperFit::Fill, output, size(px(1280.), px(360.))),
        size(px(0.), px(4.))
    );

    Ok(())
}

#[test]
fn test_ui_background_wallpaper_overscan_small_image_hides_the_edge_that_the_overscan_enlarges()
-> Result<()> {
    // -- Setup & Fixtures
    let overscan = |fitted: f32, image: f32| {
        f32::from(
            wallpaper_overscan(size(px(fitted), px(fitted)), size(px(image), px(image))).width,
        )
    };

    // -- Exec & Check
    // The overscan draws a 16 px image over 1280 px at 1366 px, so half an
    // image pixel is 42.7 px, and each side gets 43 px. The half pixel of
    // the fitted image and one more would be 41 px.
    assert_eq!(overscan(1280., 16.), 86.);
    assert_eq!(overscan(1280., 8.), 184.);
    assert_eq!(overscan(720., 8.), 104.);
    // The clip shows a 2 px image from the middle of one pixel to the
    // middle of the other.
    assert_eq!(overscan(1280., 2.), 1280.);
    // Each side hides half an image pixel of the image as it is drawn, at
    // every size and on every output.
    for fitted in [720., 1280., 2160., 3840.] {
        for image in 2..=512_u16 {
            let image = f32::from(image);
            let side = overscan(fitted, image) / 2.;
            if fitted > image {
                let half_pixel = (fitted + 2. * side) / image / 2.;
                assert!(side >= half_pixel, "{image} px over {fitted} px");
            }
        }
    }
    // An image of one pixel is drawn 511 times its fitted size.
    assert_eq!(overscan(1280., 1.), 2. * 255. * 1280.);
    // An image of 64 px or more keeps the half pixel and one more.
    for (fitted, image) in [(1280., 64.), (720., 64.), (3840., 1920.), (1280., 640.)] {
        let side = (fitted / image / 2_f32).ceil() + 1.;
        assert_eq!(overscan(fitted, image), 2. * side, "{image} px");
    }

    Ok(())
}

#[test]
fn test_ui_background_wallpaper_overscan_image_drawn_at_its_size_or_smaller_gets_none() -> Result<()>
{
    use crate::services::wallpaper::WallpaperFit;

    // -- Setup & Fixtures
    let output = size(px(1280.), px(720.));
    let none = size(px(0.), px(0.));
    let fits = [
        WallpaperFit::Fill,
        WallpaperFit::Fit,
        WallpaperFit::Cover,
        WallpaperFit::Center,
    ];

    // -- Exec & Check
    for image in [output, size(px(2560.), px(1440.))] {
        for fit in fits {
            let fitted = wallpaper_size(fit, output, image);
            assert_eq!(wallpaper_overscan(fitted, image), none, "{fit:?}");
        }
    }
    // Center draws a small image at its own size.
    let fixture = size(px(64.), px(64.));
    let centered = wallpaper_size(WallpaperFit::Center, output, fixture);
    assert_eq!(wallpaper_overscan(centered, fixture), none);
    // An image without pixels has no edge to hide.
    assert_eq!(wallpaper_overscan(output, none), none);

    Ok(())
}
