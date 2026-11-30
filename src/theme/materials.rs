//! Meniscus material rendering.
//!
//! Pure state-to-style mapping plus GPUI elements for paper, ambient glass,
//! utility glass, frost, droplet, and button controls. Interaction states
//! (resting, hovered, focused, selected, pressed, disabled) are resolved to
//! colors by pure functions so they can be tested without a display. The
//! shapes that say what a control does are in `controls`.
//!
//! Transparency is decoration, never structure. Reduced-transparency,
//! high-contrast, and power-saving preferences resolve to solid colors while
//! keeping the same layout.

use std::sync::Arc;

use gpui_kit::{
    Corners, IntoElement, PathBuilder, Pixels, RenderImage, Rgba, Role, Size, Window,
    WindowBackgroundAppearance, canvas, div, point, prelude::*, px,
};

use crate::theme::depth::{self, Card};
use crate::theme::meniscus::{Rim, Shadow};
use crate::theme::tokens::{SelectionToken, Shape};
use crate::theme::{Color, ControlState, MaterialType, Tokens, controls};

/// The colour emoji family that UI text falls back to.
pub const EMOJI_FONT_FAMILY: &str = "Noto Color Emoji";

/// Set as a global once `EMOJI_FONT_FAMILY` is installed or loaded, so that
/// `ui_font` names only a fallback the text system has.
pub struct EmojiFallback;

impl gpui_kit::Global for EmojiFallback {}

/// The font every shell surface draws its text in.
///
/// It names `EMOJI_FONT_FAMILY` as a fallback once that family is available,
/// so that an emoji the UI font lacks comes from the colour font, before the
/// text system looks through the other installed fonts. GPUI keeps the
/// fallback only because the shell loads its own copy of the font
/// (`emoji_font::fallback_copy`).
pub fn ui_font(cx: &gpui_kit::App) -> gpui_kit::Font {
    static FALLBACKS: std::sync::LazyLock<gpui_kit::FontFallbacks> =
        std::sync::LazyLock::new(|| {
            gpui_kit::FontFallbacks::from_fonts(vec![EMOJI_FONT_FAMILY.to_owned()])
        });
    let mut font = gpui_kit::font(gpui_kit::component::Theme::global(cx).font_family.clone());
    font.features = tabular_numbers();
    font.fallbacks = cx.has_global::<EmojiFallback>().then(|| FALLBACKS.clone());
    font
}

pub fn tabular_numbers() -> gpui_kit::FontFeatures {
    static FEATURES: std::sync::LazyLock<gpui_kit::FontFeatures> = std::sync::LazyLock::new(|| {
        gpui_kit::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
    });
    FEATURES.clone()
}

/// Convert a theme `Color` into a GPUI `Rgba` (0..1 components).
pub fn to_rgba(color: Color) -> Rgba {
    Rgba {
        r: color.red as f32 / 255.0,
        g: color.green as f32 / 255.0,
        b: color.blue as f32 / 255.0,
        a: color.alpha as f32 / 255.0,
    }
}

/// Convert a GPUI `Rgba` back into a theme `Color`.
#[cfg(test)]
pub fn to_color(rgba: Rgba) -> Color {
    Color::new(
        (rgba.r * 255.0).round() as u8,
        (rgba.g * 255.0).round() as u8,
        (rgba.b * 255.0).round() as u8,
        (rgba.a * 255.0).round() as u8,
    )
}

/// Linearly blend `base` toward `target` by `factor` (0..1).
pub(crate) fn blend_toward(base: Rgba, target: Rgba, factor: f32) -> Rgba {
    Rgba {
        r: base.r + (target.r - base.r) * factor,
        g: base.g + (target.g - base.g) * factor,
        b: base.b + (target.b - base.b) * factor,
        a: base.a + (target.a - base.a) * factor,
    }
}

/// Pure resolution of a control's colors for a given interaction state and
/// material. Returns (background, optional border, text).
///
/// The tokens already hold each material's fill for the preferences, solid
/// or translucent and raised for contrast, so this only applies the state.
///
/// A selection is the hug on any material: its fill, its accent border, and
/// the accent ink. Keyboard focus changes no colour here. It is the ring
/// that [`controls::focus_ring`] draws outside the control.
pub fn resolve_style(
    state: ControlState,
    kind: MaterialType,
    tokens: &Tokens,
) -> (Rgba, Option<Rgba>, Rgba) {
    if state == ControlState::Selected {
        let SelectionToken { fill, border, text } = tokens.selection;
        let border = if tokens.preferences().high_contrast {
            tokens.accent_ink
        } else {
            border
        };
        return (to_rgba(fill), Some(to_rgba(border)), to_rgba(text));
    }
    let base = tokens.material(kind);
    let background = state.fill(base.background, tokens.accent);
    let border = if tokens.preferences().high_contrast {
        Some(if kind == MaterialType::Droplet {
            tokens.accent_ink
        } else {
            tokens.fallbacks.edge
        })
    } else {
        base.border
    };
    let text = if state == ControlState::Disabled {
        base.text.mix(Color::white(), 0.35)
    } else {
        base.text
    };
    (to_rgba(background), border.map(to_rgba), to_rgba(text))
}

/// Border width for a material under the current preferences.
pub fn border_width(kind: MaterialType, tokens: &Tokens) -> f32 {
    if tokens.preferences().high_contrast {
        if kind == MaterialType::Droplet {
            2.0
        } else {
            1.0
        }
    } else {
        tokens.material(kind).border_width
    }
}

/// Corner radius for a material.
pub fn radius(kind: MaterialType, tokens: &Tokens) -> f32 {
    match tokens.material(kind).shape {
        Shape::Rounded => tokens.material(kind).radius,
        Shape::Pill => 9999.0,
    }
}

/// Build a material container element with the resolved style applied.
pub fn material_element(
    content: impl IntoElement,
    state: ControlState,
    kind: MaterialType,
    tokens: &Tokens,
) -> impl IntoElement {
    let (bg, border, text) = resolve_style(state, kind, tokens);
    let width = border_width(kind, tokens);

    let mut element = div()
        .bg(bg)
        .text_color(text)
        .p_4()
        .rounded(px(radius(kind, tokens)))
        .child(content);

    if let Some(border) = border {
        element = element.border_1().border_color(border);
        if width > 1.0 {
            // GPUI exposes per-side widths; a 2 px edge is the droplet's
            // high-contrast treatment.
            element = element.border_2().border_color(border);
        }
    }

    element
}

/// Denser utility glass for lists and navigation.
pub fn utility_element(
    content: impl IntoElement,
    state: ControlState,
    tokens: &Tokens,
) -> impl IntoElement {
    material_element(content, state, MaterialType::Utility, tokens)
}

/// Compact Utility control with a visible edge and interaction states.
///
/// It is a button to assistive technology. A caller that makes it a switch,
/// a tab, or a list item sets that role, and a caller whose control shows
/// no text adds an `aria_label`.
pub fn control(
    id: impl Into<gpui_kit::ElementId>,
    tokens: &Tokens,
    state: ControlState,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    interactive_control(id, tokens, MaterialType::Utility, state)
}

/// The droplet: the one main action of a page. Keyboard focus draws the
/// droplet's two rings.
pub fn primary_control(
    id: impl Into<gpui_kit::ElementId>,
    tokens: &Tokens,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    interactive_control(id, tokens, MaterialType::Droplet, ControlState::Resting)
        .shadow_sm()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
}

fn interactive_control(
    id: impl Into<gpui_kit::ElementId>,
    tokens: &Tokens,
    kind: MaterialType,
    state: ControlState,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (background, edge, ink) = resolve_style(state, kind, tokens);
    let (hovered, _, _) = resolve_style(ControlState::Hovered, kind, tokens);
    let (pressed, _, _) = resolve_style(ControlState::Pressed, kind, tokens);
    let selected = state == ControlState::Selected;
    // The hug takes the chip radius and a bold label (section 6.3, study 5).
    let radius = if selected {
        tokens.radii.chip
    } else {
        radius(kind, tokens)
    };
    let control = div()
        .id(id)
        .role(Role::Button)
        .h(px(tokens.controls.target))
        .px_2()
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(radius))
        .bg(background)
        .text_color(ink)
        .text_size(px(12.))
        .border_1()
        .border_color(edge.unwrap_or(background))
        .cursor_pointer()
        .focusable()
        .tab_index(0)
        .when(selected, |control| {
            control.font_weight(gpui_kit::FontWeight::BOLD)
        })
        .when(!selected, |control| {
            control
                .hover(move |style| style.bg(hovered))
                .active(move |style| style.bg(pressed))
        });
    if kind == MaterialType::Droplet {
        controls::droplet_focus(control, radius, tokens)
    } else {
        controls::focus_ring(control, radius, tokens)
    }
}

/// The bar's chrome background: ambient glass, with preference fallbacks.
pub fn bar_background(tokens: &Tokens) -> Rgba {
    resolve_style(ControlState::Resting, MaterialType::Ambient, tokens).0
}

/// The bar's hairline bottom edge.
pub fn bar_edge(tokens: &Tokens) -> Rgba {
    if tokens.preferences().high_contrast {
        to_rgba(tokens.fallbacks.edge)
    } else {
        to_rgba(tokens.hairline)
    }
}

/// The accent in use, opaque: accent marks. A control's keyboard focus is
/// [`controls::focus_ring`], and a text input's is [`controls::field`].
pub fn focus_color(tokens: &Tokens) -> Rgba {
    to_rgba(tokens.focus.color)
}

/// The primary and secondary inks on the bar's glass. Each is its designed
/// glass ink where that reads on the glass over what is behind it, and the
/// darkest ink where it does not, so the glass can stay thin.
pub fn bar_inks(tokens: &Tokens) -> (Rgba, Rgba) {
    (to_rgba(tokens.text.glass), to_rgba(tokens.text.glass_2))
}

/// The frost tint and its primary and secondary inks. The tint is raised
/// until the primary ink reads. The secondary ink is the designed one where
/// that reads on the frost, and the primary ink where it does not.
pub fn frost_palette(tokens: &Tokens) -> (Rgba, Rgba, Rgba) {
    (
        to_rgba(tokens.frost.background),
        to_rgba(tokens.colors.ink),
        to_rgba(tokens.text.frost_2),
    )
}

/// The dark frost tint and the light ink on it, for tooltips. The tint is
/// raised until the ink reads over the lightest backdrop. §2.3
pub fn dark_frost_palette(tokens: &Tokens) -> (Rgba, Rgba) {
    (
        to_rgba(tokens.dark_frost.background),
        to_rgba(tokens.dark_frost.text),
    )
}

/// The two 1 px lines of a rim: the dark one along a surface's edge and the
/// light one just inside it. High contrast draws one solid `edge` instead
/// (§2.4).
pub fn rim_lines(rim: Rim, edge: Color, tokens: &Tokens) -> (Rgba, Option<Rgba>) {
    if tokens.preferences().high_contrast {
        return (to_rgba(edge), None);
    }
    (to_rgba(rim.dark), Some(to_rgba(rim.light)))
}

/// A rounded box of `fill` with a rim along its edge, for a surface that
/// casts no shadow of its own. The box fills its parent, and `content` sits
/// inside the rim.
pub fn rimmed(
    fill: Rgba,
    radius: f32,
    (dark, light): (Rgba, Option<Rgba>),
    content: impl IntoElement,
) -> gpui_kit::Div {
    div()
        .size_full()
        .relative()
        .rounded(px(radius))
        .bg(fill)
        .border_1()
        .border_color(dark)
        .children(light.map(|light| {
            div()
                .absolute()
                .inset_0()
                .rounded(px((radius - 1.).max(0.)))
                .border_1()
                .border_color(light)
        }))
        .child(content)
}

/// The depth of one frost card: its two-stage shadow, its tint, its inner
/// and outer rims, and its nub. §2.3
///
/// A view keeps one for its card and draws [`FrostDepth::element`] behind the
/// card's content, on a surface that is larger than the card by the shadow's
/// [`depth::Margin`]. It holds the image of the shadow between frames.
#[derive(Default)]
pub struct FrostDepth {
    shadow: Option<(ShadowKey, Arc<RenderImage>)>,
}

/// What a shadow's image was drawn from.
#[derive(PartialEq)]
struct ShadowKey {
    card: Card,
    size: [u32; 2],
    scale: f32,
    layers: [(f32, f32, Color); 2],
}

impl FrostDepth {
    /// The element that draws `card` on a surface of `surface` px: the
    /// shadow around it, the frost tint inside its outline, and the rims
    /// along it. The element fills its parent, which must be the surface.
    ///
    /// The shadow and the rims stay under every preference. Reduced
    /// transparency keeps "the same rim and shadow" on its solid fill, and
    /// high contrast replaces the two rims with its 1 px edge (§2.4).
    pub fn element(
        &mut self,
        card: Card,
        surface: Size<Pixels>,
        tokens: &Tokens,
        window: &mut Window,
    ) -> impl IntoElement + use<> {
        let frost = tokens.meniscus().frost;
        let outline = card.outline();
        let shadow = self.shadow(card, &outline, surface, &frost.shadow, window);
        let (tint, _, _) = frost_palette(tokens);
        // A rim is a 1 px line: the dark one just outside the outline and
        // the light one just inside it.
        let rims = if tokens.preferences().high_contrast {
            vec![(depth::inset(&outline, 0.5), to_rgba(tokens.fallbacks.edge))]
        } else {
            vec![
                (depth::inset(&outline, -0.5), to_rgba(frost.rim.dark)),
                (depth::inset(&outline, 0.5), to_rgba(frost.rim.light)),
            ]
        };
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if let Some(shadow) = shadow {
                    let _ =
                        window.paint_image(bounds, bounds, Corners::default(), shadow, 0, false);
                }
                let polygon = |mut path: PathBuilder, outline: &[[f32; 2]]| {
                    let points: Vec<_> = outline
                        .iter()
                        .map(|&[x, y]| bounds.origin + point(px(x), px(y)))
                        .collect();
                    path.add_polygon(&points, true);
                    path.build()
                };
                if let Ok(path) = polygon(PathBuilder::fill(), &outline) {
                    window.paint_path(path, tint);
                }
                for (rim, color) in &rims {
                    if let Ok(path) = polygon(PathBuilder::stroke(px(1.)), rim) {
                        window.paint_path(path, *color);
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }

    /// The image of the shadow `card` casts on its surface, drawn again only
    /// when the card, the surface, the scale, or the shadow tokens change.
    /// `None` when the surface leaves the card no room for one.
    fn shadow(
        &mut self,
        card: Card,
        outline: &[[f32; 2]],
        surface: Size<Pixels>,
        shadow: &Shadow,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        let (wide, tall) = (f32::from(surface.width), f32::from(surface.height));
        let room = card.left > 0.
            || card.top > 0.
            || card.left + card.width < wide
            || card.top + card.height < tall;
        let scale = window.scale_factor();
        let size = [wide, tall].map(|side| (side * scale).ceil().max(0.) as u32);
        if !room || size.contains(&0) {
            self.forget(window);
            return None;
        }
        let key = ShadowKey {
            card,
            size,
            scale,
            layers: [shadow.key, shadow.contact].map(|layer| (layer.sigma, layer.y, layer.color)),
        };
        if let Some((drawn, image)) = &self.shadow
            && *drawn == key
        {
            return Some(image.clone());
        }
        self.forget(window);
        let mut pixels = depth::shadow_pixels(outline, size, scale, shadow);
        // GPUI uploads render image bytes as BGRA.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let image = image::RgbaImage::from_raw(size[0], size[1], pixels)?;
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(image)]));
        self.shadow = Some((key, image.clone()));
        Some(image)
    }

    /// Release the image of a shadow that is no longer drawn.
    fn forget(&mut self, window: &mut Window) {
        if let Some((_, image)) = self.shadow.take() {
            let _ = window.drop_image(image);
        }
    }
}

/// Use the same corner radius for the frost panel and its compositor blur.
pub fn set_frost_backdrop(window: &mut gpui_kit::Window, tokens: &Tokens) {
    window.set_client_corner_radii(px(radius(MaterialType::Frost, tokens)).into());
    window.set_background_appearance(glass_window_background(tokens));
}

/// The compositor background treatment for a glass surface.
pub fn glass_window_background(tokens: &Tokens) -> WindowBackgroundAppearance {
    if tokens.preferences().power_saver
        || tokens.preferences().reduced_transparency
        || tokens.preferences().high_contrast
    {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Blurred
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::theme::Backdrop;
    use crate::theme::Preferences;
    use crate::theme::color::MIN_TEXT_CONTRAST;

    #[test]
    fn test_theme_materials_frost_palette_secondary_ink_falls_back_where_it_would_not_read()
    -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let over_white = tokens.over(Backdrop::solid(Color::white()));

        // -- Exec
        let (tint, ink, secondary) = frost_palette(&tokens);
        let (_, _, designed) = frost_palette(&over_white);

        // -- Check
        // Over an unknown backdrop the frost stays thin and the secondary
        // text takes the primary ink. Over white it keeps its own.
        assert!(tint.a < 0.7);
        assert_eq!(to_color(ink), Color::from_rgb(0x2E, 0x34, 0x36));
        assert_eq!(to_color(secondary), Color::from_rgb(0x2E, 0x34, 0x36));
        assert_eq!(to_color(designed), Color::from_rgb(0x65, 0x67, 0x69));
        for behind in [Color::black(), Color::white()] {
            let shown = to_color(tint).over(behind);
            for color in [ink, secondary] {
                assert!(to_color(color).contrast_ratio(shown) >= MIN_TEXT_CONTRAST);
            }
        }

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_resting_uses_base_colors() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();

        // -- Exec
        let (bg, border, text) = resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);

        // -- Check
        assert_eq!(bg, to_rgba(tokens.paper.background));
        assert_eq!(
            border,
            Some(to_rgba(
                tokens.paper.border.ok_or("Should have a paper border")?
            ))
        );
        assert_eq!(text, to_rgba(tokens.paper.text));

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_focused_keeps_the_resting_border() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let (_, resting, _) = resolve_style(ControlState::Resting, MaterialType::Utility, &tokens);

        // -- Exec
        let (_, border, _) = resolve_style(ControlState::Focused, MaterialType::Utility, &tokens);

        // -- Check
        // Focus is a ring outside the control, never a border change.
        assert_eq!(border, resting);
        assert_ne!(border, Some(to_rgba(tokens.focus.color)));

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_selected_draws_the_hug_on_any_material() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();

        // -- Exec & Check
        for kind in [MaterialType::Utility, MaterialType::Frost] {
            let selected = resolve_style(ControlState::Selected, kind, &tokens);
            assert_eq!(
                selected,
                (
                    to_rgba(tokens.selection.fill),
                    Some(to_rgba(tokens.selection.border)),
                    to_rgba(tokens.selection.text),
                )
            );
            // Selection never looks like focus, or like any other state.
            for state in [
                ControlState::Resting,
                ControlState::Hovered,
                ControlState::Focused,
                ControlState::Pressed,
                ControlState::Disabled,
            ] {
                let other = resolve_style(state, kind, &tokens);
                assert_ne!(selected.0, other.0, "{state:?} fill");
                assert_ne!(selected.1, other.1, "{state:?} border");
                assert_ne!(selected.2, other.2, "{state:?} text");
            }
        }

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_selected_high_contrast_borders_in_accent_ink()
    -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::new(
            Default::default(),
            Preferences {
                high_contrast: true,
                ..Preferences::default()
            },
        );

        // -- Exec
        let (fill, border, text) =
            resolve_style(ControlState::Selected, MaterialType::Utility, &tokens);

        // -- Check
        assert_eq!(border, Some(to_rgba(tokens.accent_ink)));
        assert_eq!(fill.a, 1.);
        assert!(to_color(text).contrast_ratio(to_color(fill)) >= MIN_TEXT_CONTRAST);

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_disabled_lightens_and_mutes_text() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let (rest_bg, rest_text) = {
            let (bg, _, text) = resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);
            (bg, text)
        };

        // -- Exec
        let (dis_bg, _, dis_text) =
            resolve_style(ControlState::Disabled, MaterialType::Paper, &tokens);

        // -- Check
        assert!(dis_bg.r >= rest_bg.r && dis_bg.g >= rest_bg.g && dis_bg.b >= rest_bg.b);
        assert!(
            dis_text.r >= rest_text.r && dis_text.g >= rest_text.g && dis_text.b >= rest_text.b
        );

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_pressed_darkens_background() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let (rest_bg, _, _) = resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);

        // -- Exec
        let (pres_bg, _, _) = resolve_style(ControlState::Pressed, MaterialType::Paper, &tokens);

        // -- Check
        assert!(pres_bg.r <= rest_bg.r && pres_bg.g <= rest_bg.g && pres_bg.b <= rest_bg.b);

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_reduced_transparency_draws_solid_fills() -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();
        tokens.set_preferences(Preferences {
            reduced_transparency: true,
            ..Preferences::default()
        });

        // -- Exec
        let (ambient, _, _) = resolve_style(ControlState::Resting, MaterialType::Ambient, &tokens);
        let (utility, _, _) = resolve_style(ControlState::Resting, MaterialType::Utility, &tokens);
        let (frost, _, _) = resolve_style(ControlState::Resting, MaterialType::Frost, &tokens);

        // -- Check
        // Glass is lifted by its tint for #6E7274; the others read as they are.
        assert_eq!(to_color(ambient), tokens.ambient.background);
        assert_eq!(to_color(utility), tokens.fallbacks.utility);
        assert_eq!(to_color(frost), tokens.fallbacks.frost);
        for fill in [ambient, utility, frost] {
            assert_eq!(fill.a, 1.0);
        }

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_power_saver_keeps_tint_and_asks_for_no_blur() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();
        tokens.set_preferences(Preferences {
            power_saver: true,
            ..Preferences::default()
        });

        // -- Exec
        let (ambient, _, _) = resolve_style(ControlState::Resting, MaterialType::Ambient, &tokens);

        // -- Check
        assert_eq!(ambient.a, tokens.ambient.background.alpha as f32 / 255.0);
        assert_eq!(
            (ambient.r * 255.0).round() as u8,
            tokens.ambient.background.red
        );
        assert_eq!(
            glass_window_background(&tokens),
            WindowBackgroundAppearance::Transparent
        );

        Ok(())
    }

    #[test]
    fn test_theme_materials_glass_window_background_default_asks_for_blur() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();

        // -- Exec & Check
        assert_eq!(
            glass_window_background(&tokens),
            WindowBackgroundAppearance::Blurred
        );

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_high_contrast_uses_dark_edge() -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();
        tokens.set_preferences(Preferences {
            high_contrast: true,
            ..Preferences::default()
        });

        // -- Exec
        let (_, border, _) = resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);

        // -- Check
        assert_eq!(border, Some(to_rgba(tokens.fallbacks.edge)));
        assert_eq!(border_width(MaterialType::Droplet, &tokens), 2.0);

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_paper_contrast_meets_minimum_in_enabled_states()
    -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();

        // -- Exec & Check
        for state in [
            ControlState::Resting,
            ControlState::Hovered,
            ControlState::Focused,
            ControlState::Pressed,
        ] {
            let (bg, _, text) = resolve_style(state, MaterialType::Paper, &tokens);
            assert!(
                to_color(text).contrast_ratio(to_color(bg)) >= MIN_TEXT_CONTRAST,
                "paper text must stay readable in state {state:?}"
            );
        }

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_disabled_text_is_muted_but_still_present() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let (rest_bg, _, rest_text) =
            resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);

        // -- Exec
        let (dis_bg, _, dis_text) =
            resolve_style(ControlState::Disabled, MaterialType::Paper, &tokens);

        // -- Check
        assert!(
            to_color(dis_text).contrast_ratio(to_color(dis_bg))
                < to_color(rest_text).contrast_ratio(to_color(rest_bg))
        );

        Ok(())
    }

    #[test]
    fn test_theme_materials_bar_inks_fall_back_to_the_darkest_ink_where_glass_ink_would_not_read()
    -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let over_white = tokens.over(Backdrop::solid(Color::white()));
        let tint = bar_background(&tokens);
        assert!(tint.a < 0.7);

        // -- Exec
        let (primary, secondary) = bar_inks(&tokens);
        let designed = bar_inks(&over_white);

        // -- Check
        // Over an unknown backdrop the glass stays thin and its text takes
        // the darkest ink. Over white it keeps the designed glass inks.
        assert_eq!(to_color(primary), Color::from_rgb(0x2E, 0x34, 0x36));
        assert_eq!(to_color(secondary), Color::from_rgb(0x2E, 0x34, 0x36));
        assert_eq!(to_color(designed.0), Color::from_rgb(0x4B, 0x50, 0x52));
        assert_eq!(to_color(designed.1), Color::from_rgb(0x6E, 0x72, 0x74));
        let shown = to_color(tint).over(Color::black());
        for ink in [primary, secondary] {
            assert!(to_color(ink).contrast_ratio(shown) >= MIN_TEXT_CONTRAST);
        }

        Ok(())
    }

    #[test]
    fn test_theme_materials_bar_inks_read_on_every_solid_fallback() -> Result<()> {
        // -- Exec & Check
        for preferences in [
            Preferences {
                reduced_transparency: true,
                ..Preferences::default()
            },
            Preferences {
                high_contrast: true,
                ..Preferences::default()
            },
        ] {
            let tokens = Tokens::new(Default::default(), preferences);
            let (primary, secondary) = bar_inks(&tokens);
            let fill = to_color(bar_background(&tokens));
            assert_eq!(fill.alpha, 255);
            for ink in [primary, secondary] {
                assert!(to_color(ink).contrast_ratio(fill) >= MIN_TEXT_CONTRAST);
            }
        }

        Ok(())
    }

    #[test]
    fn test_theme_materials_tokens_built_in_droplet_text_readable_on_accent_wash() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        assert!(
            tokens
                .droplet
                .text
                .contrast_ratio(tokens.droplet.background)
                >= 4.5
        );

        Ok(())
    }
}

// endregion: --- Tests
