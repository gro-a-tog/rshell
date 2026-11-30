//! Meniscus material rendering.
//!
//! Pure state-to-style mapping plus GPUI elements for paper, ambient glass,
//! utility glass, frost, droplet, and button controls. Interaction states
//! (resting, hovered, focused, pressed, disabled) are resolved to colors by
//! pure functions so they can be tested without a display.
//!
//! Transparency is decoration, never structure. Reduced-transparency,
//! high-contrast, and power-saving preferences resolve to solid colors while
//! keeping the same layout.

use gpui_kit::{IntoElement, Rgba, WindowBackgroundAppearance, div, prelude::*, px};

use crate::theme::{Color, ControlState, MaterialType, Shape, Tokens};

/// The colour emoji family that UI text falls back to.
pub const EMOJI_FONT_FAMILY: &str = "Noto Color Emoji";

/// Set as a global once `EMOJI_FONT_FAMILY` is installed or loaded, so that
/// `ui_font` names only a fallback the text system has.
pub struct EmojiFallback;

impl gpui_kit::Global for EmojiFallback {}

/// The font every shell surface draws its text in.
///
/// It names `EMOJI_FONT_FAMILY` as a fallback once that family is available.
/// GPUI 0.3.11 drops a fallback family whose font has no Latin `m`
/// (`load_family` in gpui-pre-wgpu's `cosmic_text_system.rs`), and Noto Color
/// Emoji has none. Until GPUI keeps it, cosmic-text's own fallback order
/// picks the emoji font, and a font earlier in that order, such as DejaVu
/// Sans, draws the emoji it covers in monochrome.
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

/// Resolve the resting background and text for a material under preferences.
fn material_colors(kind: MaterialType, tokens: &Tokens) -> (Color, Color) {
    let base = tokens.material(kind);
    let preferences = tokens.preferences;
    let fallbacks = tokens.fallbacks;

    // Transparency is decoration. When it is not wanted, the surface becomes
    // solid. Power saving keeps the tint and only drops the compositor blur.
    let solid = preferences.reduced_transparency || preferences.high_contrast;
    let background = if solid {
        match kind {
            MaterialType::Ambient => fallbacks.glass,
            MaterialType::Utility => fallbacks.utility,
            MaterialType::Frost => fallbacks.frost,
            MaterialType::Paper | MaterialType::Droplet => base.background,
        }
    } else {
        base.background
    };

    (background, base.text)
}

/// Pure resolution of a control's colors for a given interaction state and
/// material. Returns (background, optional border, text).
pub fn resolve_style(
    state: ControlState,
    kind: MaterialType,
    tokens: &Tokens,
) -> (Rgba, Option<Rgba>, Rgba) {
    let base = tokens.material(kind);
    let (background, text) = material_colors(kind, tokens);
    let mut bg = to_rgba(background);
    let mut border = if tokens.preferences.high_contrast {
        let edge = if kind == MaterialType::Droplet {
            tokens.accent_ink
        } else {
            tokens.fallbacks.edge
        };
        Some(to_rgba(edge))
    } else {
        base.border.map(to_rgba)
    };
    let mut text = to_rgba(text);

    match state {
        ControlState::Resting => {}
        ControlState::Hovered => {
            bg = blend_toward(bg, to_rgba(Color::white()), 0.10);
            bg = blend_toward(bg, to_rgba(tokens.accent), 0.04);
        }
        ControlState::Focused => {
            bg = blend_toward(bg, to_rgba(tokens.focus.color), 0.10);
            border = Some(to_rgba(tokens.focus.color));
        }
        ControlState::Pressed => {
            bg = blend_toward(bg, to_rgba(Color::black()), 0.10);
        }
        ControlState::Disabled => {
            bg = blend_toward(bg, to_rgba(Color::white()), 0.30);
            text = blend_toward(text, to_rgba(Color::white()), 0.35);
        }
    }

    (bg, border, text)
}

/// Border width for a material under the current preferences.
pub fn border_width(kind: MaterialType, tokens: &Tokens) -> f32 {
    if tokens.preferences.high_contrast {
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
pub fn control(
    id: impl Into<gpui_kit::ElementId>,
    tokens: &Tokens,
    state: ControlState,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    interactive_control(id, tokens, MaterialType::Utility, state)
}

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
    let focus = focus_color(tokens);
    div()
        .id(id)
        .h(px(28.))
        .px_2()
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(radius(kind, tokens)))
        .bg(background)
        .text_color(ink)
        .text_size(px(12.))
        .border_1()
        .border_color(edge.unwrap_or(background))
        .cursor_pointer()
        .focusable()
        .tab_index(0)
        .hover(move |style| style.bg(hovered))
        .active(move |style| style.bg(pressed))
        .focus_visible(move |style| style.border_color(focus))
}

/// The bar's chrome background: ambient glass, with preference fallbacks.
pub fn bar_background(tokens: &Tokens) -> Rgba {
    resolve_style(ControlState::Resting, MaterialType::Ambient, tokens).0
}

/// The bar's hairline bottom edge.
pub fn bar_edge(tokens: &Tokens) -> Rgba {
    if tokens.preferences.high_contrast {
        to_rgba(tokens.fallbacks.edge)
    } else {
        to_rgba(Color::new(0, 0, 0, 26))
    }
}

/// Focus ring color for keyboard focus indicators.
pub fn focus_color(tokens: &Tokens) -> Rgba {
    to_rgba(tokens.focus.color)
}

/// Text for light glass over the darkest possible wallpaper.
pub fn bar_inks(tokens: &Tokens) -> (Rgba, Rgba) {
    readable_glass_inks(bar_background(tokens), tokens)
}

/// Frost popup colors with enough tint for dark text against black wallpaper.
pub fn frost_palette(tokens: &Tokens) -> (Rgba, Rgba, Rgba) {
    let (mut tint, _, _) = resolve_style(ControlState::Resting, MaterialType::Frost, tokens);
    tint.a = tint.a.max(0.64);
    let (ink, secondary) = readable_glass_inks(tint, tokens);
    (tint, ink, secondary)
}

fn readable_glass_inks(tint: Rgba, tokens: &Tokens) -> (Rgba, Rgba) {
    // Black wallpaper gives the light tint its darkest composited background.
    let darkest_background = to_color(Rgba {
        r: tint.r * tint.a,
        g: tint.g * tint.a,
        b: tint.b * tint.a,
        a: 1.0,
    });
    let readable = |preferred: Color, fallback: Color| {
        if preferred.contrast_ratio(darkest_background) >= crate::theme::MIN_TEXT_CONTRAST {
            to_rgba(preferred)
        } else {
            to_rgba(fallback)
        }
    };
    (
        readable(tokens.ink_glass, Color::black()),
        readable(tokens.ink_glass_secondary, Color::from_rgb(20, 22, 23)),
    )
}

/// Use the same corner radius for the frost panel and its compositor blur.
pub fn set_frost_backdrop(window: &mut gpui_kit::Window, tokens: &Tokens) {
    window.set_client_corner_radii(px(radius(MaterialType::Frost, tokens)).into());
    window.set_background_appearance(glass_window_background(tokens));
}

/// The compositor background treatment for a glass surface.
pub fn glass_window_background(tokens: &Tokens) -> WindowBackgroundAppearance {
    if tokens.preferences.power_saver
        || tokens.preferences.reduced_transparency
        || tokens.preferences.high_contrast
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
    use crate::theme::{MIN_TEXT_CONTRAST, Preferences};

    #[test]
    fn test_theme_materials_frost_palette_inks_remain_readable_over_black_wallpaper() -> Result<()>
    {
        // -- Exec
        let (tint, ink, secondary) = frost_palette(&Tokens::built_in());

        // -- Check
        assert!(tint.a < 1.);
        let black_backdrop = to_color(Rgba {
            r: tint.r * tint.a,
            g: tint.g * tint.a,
            b: tint.b * tint.a,
            a: 1.,
        });
        for color in [ink, secondary] {
            assert!(to_color(color).contrast_ratio(black_backdrop) >= MIN_TEXT_CONTRAST);
        }

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_resting_uses_base_colors() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::built_in();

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
    fn test_theme_materials_resolve_style_focused_adds_focus_border() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::built_in();

        // -- Exec
        let (_, border, _) = resolve_style(ControlState::Focused, MaterialType::Paper, &tokens);

        // -- Check
        assert_eq!(border, Some(to_rgba(tokens.focus.color)));

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_disabled_lightens_and_mutes_text() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::built_in();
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
        let tokens = Tokens::built_in();
        let (rest_bg, _, _) = resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);

        // -- Exec
        let (pres_bg, _, _) = resolve_style(ControlState::Pressed, MaterialType::Paper, &tokens);

        // -- Check
        assert!(pres_bg.r <= rest_bg.r && pres_bg.g <= rest_bg.g && pres_bg.b <= rest_bg.b);

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_reduced_transparency_replaces_glass_with_solid_tints()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::built_in();
        tokens.preferences = Preferences {
            reduced_transparency: true,
            ..Preferences::default()
        };

        // -- Exec
        let (ambient, _, _) = resolve_style(ControlState::Resting, MaterialType::Ambient, &tokens);
        let (utility, _, _) = resolve_style(ControlState::Resting, MaterialType::Utility, &tokens);
        let (frost, _, _) = resolve_style(ControlState::Resting, MaterialType::Frost, &tokens);

        // -- Check
        assert_eq!(to_color(ambient), tokens.fallbacks.glass);
        assert_eq!(to_color(utility), tokens.fallbacks.utility);
        assert_eq!(to_color(frost), tokens.fallbacks.frost);
        assert_eq!(ambient.a, 1.0);
        assert_eq!(utility.a, 1.0);

        Ok(())
    }

    #[test]
    fn test_theme_materials_resolve_style_power_saver_keeps_tint_and_asks_for_no_blur() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut tokens = Tokens::built_in();
        tokens.preferences = Preferences {
            power_saver: true,
            ..Preferences::default()
        };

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
        let tokens = Tokens::built_in();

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
        let mut tokens = Tokens::built_in();
        tokens.preferences = Preferences {
            high_contrast: true,
            ..Preferences::default()
        };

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
        let tokens = Tokens::built_in();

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
        let tokens = Tokens::built_in();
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
    fn test_theme_materials_tokens_built_in_glass_inks_meet_contrast_on_solid_fallbacks()
    -> Result<()> {
        // -- Exec
        let tokens = Tokens::built_in();

        // -- Check
        // The primary glass ink carries the text on the solid fallbacks.
        assert!(tokens.ink_glass.contrast_ratio(tokens.fallbacks.utility) >= MIN_TEXT_CONTRAST);
        assert!(tokens.ink_glass.contrast_ratio(tokens.fallbacks.glass) >= MIN_TEXT_CONTRAST);
        // The secondary glass ink carries the text on the glass tint itself.
        assert!(
            tokens
                .ink_glass_secondary
                .contrast_ratio(tokens.ambient.background)
                >= MIN_TEXT_CONTRAST
        );

        Ok(())
    }

    #[test]
    fn test_theme_materials_bar_inks_readable_with_glass_over_black_wallpaper() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::built_in();
        let tint = bar_background(&tokens);
        assert!(tint.a < 1.0);
        let background = Color::from_rgb(130, 130, 129);

        // -- Exec
        let (primary, secondary) = bar_inks(&tokens);

        // -- Check
        assert_ne!(primary, secondary);
        for ink in [primary, secondary] {
            assert!(to_color(ink).contrast_ratio(background) >= MIN_TEXT_CONTRAST);
        }

        Ok(())
    }

    #[test]
    fn test_theme_materials_bar_inks_fallback_secondary_stays_readable() -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::built_in();
        tokens.preferences = Preferences {
            reduced_transparency: true,
            ..Preferences::default()
        };

        // -- Exec
        let ink = to_color(bar_inks(&tokens).1);

        // -- Check
        assert!(ink.contrast_ratio(tokens.fallbacks.glass) >= MIN_TEXT_CONTRAST);
        assert!(ink.contrast_ratio(tokens.fallbacks.utility) >= MIN_TEXT_CONTRAST);

        Ok(())
    }

    #[test]
    fn test_theme_materials_tokens_built_in_droplet_text_readable_on_accent_wash() -> Result<()> {
        // -- Exec
        let tokens = Tokens::built_in();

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
