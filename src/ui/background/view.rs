//! The wallpaper surface.

use gpui_kit::{Context, IntoElement, Render, Window, div, img, prelude::*, px, size};

/// Noninteractive background surface for wallpaper rendering.
pub struct BackgroundSurface {
    render_image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    image_size: Option<(u32, u32)>,
    fit: crate::services::wallpaper::WallpaperFit,
}

impl BackgroundSurface {
    pub fn set_render_image(
        &mut self,
        render_image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
        image_size: Option<(u32, u32)>,
    ) {
        self.render_image = render_image;
        self.image_size = image_size;
    }

    pub fn set_fit(&mut self, fit: crate::services::wallpaper::WallpaperFit) {
        self.fit = fit;
    }

    pub fn new_from_render_image(
        render_image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
        image_size: Option<(u32, u32)>,
        fit: crate::services::wallpaper::WallpaperFit,
    ) -> Self {
        Self {
            render_image,
            image_size,
            fit,
        }
    }
}

impl Render for BackgroundSurface {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let surface = div()
            .w(viewport.width)
            .h(viewport.height)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();
        let (Some(image), Some((width, height))) = (&self.render_image, self.image_size) else {
            return surface;
        };
        let image_size = size(px(width as f32), px(height as f32));
        let fitted = wallpaper_size(self.fit, viewport, image_size);
        let overscan = wallpaper_overscan(fitted, image_size);
        // The clip has the fitted size. The image's own edges, which GPUI
        // blends with the empty space beside them, fall outside it.
        surface.child(
            div()
                .w(fitted.width)
                .h(fitted.height)
                .flex_none()
                .relative()
                .overflow_hidden()
                .child(
                    img(gpui_kit::ImageSource::Render(image.clone()))
                        .absolute()
                        .left(-overscan.width / 2.)
                        .top(-overscan.height / 2.)
                        .w(fitted.width + overscan.width)
                        .h(fitted.height + overscan.height)
                        .object_fit(gpui_kit::ObjectFit::Fill),
                ),
        )
    }
}

/// How much larger than `fitted` a wallpaper is drawn on each axis, in whole
/// pixels that the two sides share evenly.
///
/// GPUI enlarges an image with a linear sampler and no padding around it, so
/// the pixels within half an image pixel of the image's edge blend with the
/// empty space beside it and turn partly transparent. On an axis that
/// enlarges the image, each side gets that half image pixel, rounded up to a
/// whole pixel, and one pixel more for an edge that falls between two
/// pixels. An axis that draws the image at its own size or smaller gets
/// none.
///
/// The overscan enlarges the image further, and the blended edge with it.
/// The one pixel more covers that growth for an image of some 32 pixels or
/// more. A smaller image gets what hides half an image pixel as the overscan
/// draws it, which is `fitted / (2 * (image - 1))` on each side. An image of
/// one pixel is its own edge and blends everywhere but at its centre, so it
/// gets `ONE_PIXEL_OVERSCAN` times its fitted size on each side.
pub(in crate::ui) fn wallpaper_overscan(
    fitted: gpui_kit::Size<gpui_kit::Pixels>,
    image: gpui_kit::Size<gpui_kit::Pixels>,
) -> gpui_kit::Size<gpui_kit::Pixels> {
    let axis = |fitted: gpui_kit::Pixels, image: gpui_kit::Pixels| {
        if image <= px(0.) || fitted <= image {
            return px(0.);
        }
        let image_pixel = fitted / image;
        let side = (image_pixel / 2.).ceil() + 1.;
        let enlarged = if image < px(2.) {
            fitted / px(1.) * ONE_PIXEL_OVERSCAN
        } else {
            (fitted / (image - px(1.)) / 2.).ceil()
        };
        px(2. * side.max(enlarged))
    };
    size(
        axis(fitted.width, image.width),
        axis(fitted.height, image.height),
    )
}

/// How many times its fitted size a wallpaper of one pixel is drawn larger
/// on each side. The clip then shows the 511th of the image around its
/// centre, where the blend with the empty space beside the image is under
/// half a step of an 8-bit colour.
const ONE_PIXEL_OVERSCAN: f32 = 255.;

pub(in crate::ui) fn wallpaper_size(
    fit: crate::services::wallpaper::WallpaperFit,
    viewport: gpui_kit::Size<gpui_kit::Pixels>,
    image: gpui_kit::Size<gpui_kit::Pixels>,
) -> gpui_kit::Size<gpui_kit::Pixels> {
    use crate::services::wallpaper::WallpaperFit;
    let horizontal = viewport.width / image.width;
    let vertical = viewport.height / image.height;
    match fit {
        WallpaperFit::Fill => viewport,
        WallpaperFit::Fit => image.map(|dimension| dimension * horizontal.min(vertical)),
        WallpaperFit::Cover => image.map(|dimension| dimension * horizontal.max(vertical)),
        WallpaperFit::Center => image,
    }
}
