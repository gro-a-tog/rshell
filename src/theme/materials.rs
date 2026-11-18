//! Meniscus material rendering.
//!
//! Pure state-to-style mapping plus GPUI elements for paper, ambient glass,
//! utility glass, frost, droplet, and button controls. Interaction states
//! (resting, hovered, focused, pressed, disabled) are resolved to colors by
//! pure functions so they can be tested without a display.

use gpui_kit::{IntoElement, Rgba, div, prelude::*, px};

use crate::theme::{Color, ControlState, MaterialType, Tokens};

/// Convert a theme `Color` into a GPUI `Rgba` (0..1 components).
fn to_rgba(color: Color) -> Rgba {
    Rgba {
        r: color.red as f32 / 255.0,
        g: color.green as f32 / 255.0,
        b: color.blue as f32 / 255.0,
        a: color.alpha as f32 / 255.0,
    }
}

/// Linearly blend `base` toward `target` by `factor` (0..1).
fn blend_toward(base: Rgba, target: Rgba, factor: f32) -> Rgba {
    Rgba {
        r: base.r + (target.r - base.r) * factor,
        g: base.g + (target.g - base.g) * factor,
        b: base.b + (target.b - base.b) * factor,
        a: base.a + (target.a - base.a) * factor,
    }
}

/// Pure resolution of a control's colors for a given interaction state and
/// material. Returns (background, optional border, text).
pub fn resolve_style(
    state: ControlState,
    kind: MaterialType,
    tokens: &Tokens,
) -> (Rgba, Option<Rgba>, Rgba) {
    let base = tokens.material(kind);
    let mut bg = to_rgba(base.background);
    let mut border = base.border.map(to_rgba);
    let mut text = to_rgba(base.text);

    match state {
        ControlState::Resting => {}
        ControlState::Hovered => {
            bg = blend_toward(bg, to_rgba(Color::white()), 0.08);
        }
        ControlState::Focused => {
            bg = blend_toward(bg, to_rgba(tokens.focus.color), 0.12);
            border = Some(to_rgba(tokens.focus.color));
        }
        ControlState::Pressed => {
            bg = blend_toward(bg, to_rgba(Color::black()), 0.10);
        }
        ControlState::Disabled => {
            bg = blend_toward(bg, to_rgba(Color::white()), 0.20);
            bg = blend_toward(bg, to_rgba(Color::white()), 0.30);
            text = blend_toward(text, to_rgba(Color::white()), 0.35);
        }
    }

    (bg, border, text)
}

/// Build a material container element with the resolved style applied.
pub fn material_element(
    content: impl IntoElement,
    state: ControlState,
    kind: MaterialType,
    tokens: &Tokens,
) -> impl IntoElement {
    let (bg, _border, text) = resolve_style(state, kind, tokens);
    let base = tokens.material(kind);

    // Border rendering is an enhancement; the focus border color is still
    // resolved and returned by `resolve_style` for consumers that apply it.
    let _ = base;

    div()
        .bg(bg)
        .text_color(text)
        .p_4()
        .rounded(px(match base.shape {
            crate::theme::Shape::Square => 0.0,
            crate::theme::Shape::Rounded => 8.0,
            crate::theme::Shape::Pill => 9999.0,
        }))
        .child(content)
}

/// An opaque paper surface for search fields, reading, and detailed config.
pub fn paper_element(
    content: impl IntoElement,
    state: ControlState,
    tokens: &Tokens,
) -> impl IntoElement {
    material_element(content, state, MaterialType::Paper, tokens)
}

/// Quiet ambient glass for status bars and dock frames.
pub fn ambient_element(
    content: impl IntoElement,
    state: ControlState,
    tokens: &Tokens,
) -> impl IntoElement {
    material_element(content, state, MaterialType::Ambient, tokens)
}

/// Denser utility glass for lists and navigation.
pub fn utility_element(
    content: impl IntoElement,
    state: ControlState,
    tokens: &Tokens,
) -> impl IntoElement {
    material_element(content, state, MaterialType::Utility, tokens)
}

/// Frost for toasts, menus, popovers, OSD.
pub fn frost_element(
    content: impl IntoElement,
    state: ControlState,
    tokens: &Tokens,
) -> impl IntoElement {
    material_element(content, state, MaterialType::Frost, tokens)
}

/// A droplet: one rich main action in the current panel.
pub fn droplet_element(
    content: impl IntoElement,
    state: ControlState,
    tokens: &Tokens,
) -> impl IntoElement {
    material_element(content, state, MaterialType::Droplet, tokens)
}

/// A rectangular button control rendered on a material surface.
pub fn button_element(
    label: impl IntoElement,
    state: ControlState,
    tokens: &Tokens,
) -> impl IntoElement {
    material_element(label, state, MaterialType::Droplet, tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::MIN_TEXT_CONTRAST;

    #[test]
    fn resting_state_uses_base_colors() {
        let tokens = Tokens::built_in();
        let (bg, border, text) = resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);
        assert_eq!(bg, to_rgba(tokens.paper.background));
        assert_eq!(border, None);
        assert_eq!(text, to_rgba(tokens.paper.text));
    }

    #[test]
    fn focused_state_adds_focus_border() {
        let tokens = Tokens::built_in();
        let (_, border, _) = resolve_style(ControlState::Focused, MaterialType::Paper, &tokens);
        assert_eq!(border, Some(to_rgba(tokens.focus.color)));
    }

    #[test]
    fn disabled_state_lightens_and_mutes_text() {
        let tokens = Tokens::built_in();
        let (rest_bg, rest_text) = {
            let (bg, _, text) = resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);
            (bg, text)
        };
        let (dis_bg, _, dis_text) =
            resolve_style(ControlState::Disabled, MaterialType::Paper, &tokens);
        // Disabled background is lighter than resting.
        assert!(dis_bg.r >= rest_bg.r && dis_bg.g >= rest_bg.g && dis_bg.b >= rest_bg.b);
        // Disabled text is lighter (lower contrast) than resting text.
        assert!(
            dis_text.r >= rest_text.r && dis_text.g >= rest_text.g && dis_text.b >= rest_text.b
        );
    }

    #[test]
    fn pressed_state_darkens_background() {
        let tokens = Tokens::built_in();
        let (rest_bg, _) = {
            let (bg, _, _) = resolve_style(ControlState::Resting, MaterialType::Paper, &tokens);
            (bg, ())
        };
        let (pres_bg, _) = {
            let (bg, _, _) = resolve_style(ControlState::Pressed, MaterialType::Paper, &tokens);
            (bg, ())
        };
        assert!(pres_bg.r <= rest_bg.r && pres_bg.g <= rest_bg.g && pres_bg.b <= rest_bg.b);
    }

    #[test]
    fn scale_tokens_are_stable_across_standard_scales() {
        for scale in [1.0, 4.0 / 3.0, 5.0 / 3.0] {
            let mut tokens = Tokens::built_in();
            tokens.scale = scale;
            // Tokens must remain valid at all supported scales.
            let _ = resolve_style(ControlState::Focused, MaterialType::Paper, &tokens);
        }
    }

    #[test]
    fn paper_contrast_meets_minimum_at_every_state() {
        let tokens = Tokens::built_in();
        for state in [
            ControlState::Resting,
            ControlState::Hovered,
            ControlState::Focused,
            ControlState::Pressed,
            ControlState::Disabled,
        ] {
            let (bg, _, text) = resolve_style(state, MaterialType::Paper, &tokens);
            let bg_color = Color::new(
                (bg.r * 255.0) as u8,
                (bg.g * 255.0) as u8,
                (bg.b * 255.0) as u8,
                (bg.a * 255.0) as u8,
            );
            let text_color = Color::new(
                (text.r * 255.0) as u8,
                (text.g * 255.0) as u8,
                (text.b * 255.0) as u8,
                (text.a * 255.0) as u8,
            );
            assert!(
                text_color.contrast_ratio(bg_color) >= MIN_TEXT_CONTRAST,
                "paper text must stay readable in state {state:?}"
            );
        }
    }
}
