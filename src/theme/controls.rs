//! Meniscus control shapes: the shape of a control says what it does.
//!
//! Section 3 of the design language gives each kind of control a shape, and
//! sections 5.1 and 8 give each state a signal of its own, so that on,
//! chosen, selected, and focused never look alike:
//!
//! | Meaning | Signal | Built by |
//! |---|---|---|
//! | on or off | a pill track with an accent fill and a droplet knob | [`toggle`], [`switch`] |
//! | one of a few | a group whose chosen segment is a mini droplet | [`segmented`], [`segment`] |
//! | selected row or tab | the hug, with a bold accent-ink label | [`ghost`] or `materials::control` in [`ControlState::Selected`] |
//! | keyboard focus | a ring that stands off the control: one on a rounded rectangle, two on a droplet, and a ring at the edge of a text input with an accent border | [`focus_ring`], [`droplet_focus`], [`field`] |
//! | a tool on frost | no fill until hover | [`ghost`] |
//!
//! A failure is not a control state. It is danger ink with an icon, drawn by
//! the surface that reports it.
//!
//! The colours are resolved by pure functions ([`ghost_style`],
//! [`segment_style`], [`switch_style`]) so they are tested without a display.
//! Every control here is a tab stop that Enter or Space activates, shows the
//! focus ring, and exposes its role and state to assistive technology.

use gpui_kit::{
    AnyWindowHandle, App, BorderStyle, Bounds, BoxShadow, Corners, Div, ElementId, FontWeight,
    Global, Hsla, Pixels, Rgba, Role, ScrollHandle, SharedString, Stateful, Toggled,
    WeakFocusHandle, Window, canvas, div, point, prelude::*, px, quad, transparent_black,
};

use crate::theme::materials::{bar_edge, resolve_style, to_rgba};
use crate::theme::meniscus::{DropletFocus, FocusRing, InputFocus, Segmented, Toggle};
use crate::theme::tokens::FocusToken;
use crate::theme::{Color, ControlState, MaterialType, Tokens};

/// The width of the edge every control keeps, drawn or not, so a control
/// does not move when a state gives it a border.
const EDGE: f32 = 1.;

/// A control's label size, 13 px. §5.2
const LABEL: f32 = 13.;

/// The mark a keyboard-focused control leaves in the text style its children
/// inherit: a text background nothing can see.
///
/// GPUI 0.3.11 has no outline, and `focus_visible` refines only the focused
/// element, with no group form as `group_hover` is for hover. A box shadow
/// cannot leave the gap, because it is filled. The text style is the one
/// thing a focused element's refinement hands down to its children, so the
/// ring, a child, reads this mark there.
const FOCUS_MARK: Hsla = Hsla {
    h: 0.6,
    s: 1.,
    l: 0.5,
    a: 0.,
};

/// The shape that decides how a control draws keyboard focus. §4.2, §8
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FocusShape {
    /// A rounded rectangle: one ring that stands off it.
    Rectangle,

    /// A droplet: two rings, the outer one softer.
    Droplet,

    /// A text input: a ring at its edge, around an accent border.
    Input,
}

/// One ring of keyboard focus, resolved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ring {
    /// The ring's width in px.
    pub width: f32,

    /// The gap between the control's edge and the ring in px.
    pub gap: f32,

    /// The ring's colour: the accent at the ring's opacity.
    pub color: Rgba,
}

/// One ring as it is painted: a quad with a border and no fill.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RingQuad {
    bounds: Bounds<Pixels>,

    /// The corner radius, which fits in `bounds`.
    radius: Pixels,
    width: Pixels,
    color: Rgba,
}

/// What brings the control with keyboard focus into view.
///
/// GPUI moves focus without scrolling, and a control knows neither the
/// container that scrolls it nor its own focus handle. So a scrolling
/// container names itself here while it paints ([`reveal_focus`]), and the
/// rings of the focused control, which paint inside it, move its contents.
#[derive(Default)]
struct Reveal {
    /// The scrolling container whose contents are being painted, and its
    /// window.
    container: Option<(AnyWindowHandle, ScrollHandle)>,

    /// The focus that was last brought into view. A control is revealed
    /// once, when the keyboard reaches it, so the page scrolls freely after.
    revealed: Option<WeakFocusHandle>,
}

impl Global for Reveal {}

/// A toggle's resolved look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwitchStyle {
    /// The track's fill: the accent when on.
    pub track: Rgba,

    /// The track's edge, drawn only under high contrast.
    pub edge: Rgba,

    /// The knob's fill.
    pub knob: Rgba,

    /// The knob's edge.
    pub knob_edge: Rgba,

    /// The knob's diameter in px.
    pub knob_size: f32,

    /// The knob's distance from the track's left edge in px.
    pub knob_offset: f32,
}

// region:    --- Styles

/// Pure resolution of a ghost control's colours for a state. Returns
/// (background, optional border, text).
///
/// A ghost control sits on frost and has no fill until hover, so its text is
/// frost's and glass is never stacked on glass (section 7.1, panels with
/// fields). Its hovered and pressed fills are utility glass's. Selected, it
/// draws the hug. Keyboard focus changes no colour: it is the ring.
pub fn ghost_style(state: ControlState, tokens: &Tokens) -> (Rgba, Option<Rgba>, Rgba) {
    let edge = tokens
        .preferences()
        .high_contrast
        .then(|| to_rgba(tokens.fallbacks.edge));
    let ink = tokens.frost.text;
    let clear = to_rgba(Color::new(0, 0, 0, 0));
    match state {
        ControlState::Selected => resolve_style(state, MaterialType::Frost, tokens),
        ControlState::Resting | ControlState::Focused => (clear, edge, to_rgba(ink)),
        ControlState::Hovered | ControlState::Pressed => (
            to_rgba(state.fill(tokens.utility.background, tokens.accent)),
            edge,
            to_rgba(ink),
        ),
        // Section 5.1 keeps the lightest ink for disabled text.
        ControlState::Disabled => (clear, edge, to_rgba(tokens.colors.ink_3)),
    }
}

/// Pure resolution of a segment's colours. Returns (background, optional
/// border, text).
///
/// The chosen segment is a mini droplet: the droplet's body, its refraction
/// edge, and a bold accent-ink label. The others are ghosts.
pub fn segment_style(chosen: bool, tokens: &Tokens) -> (Rgba, Option<Rgba>, Rgba) {
    if chosen {
        resolve_style(ControlState::Resting, MaterialType::Droplet, tokens)
    } else {
        let (fill, _, ink) = ghost_style(ControlState::Resting, tokens);
        (fill, None, ink)
    }
}

/// Pure resolution of the rings keyboard focus draws around a control of
/// `shape`, the innermost first.
///
/// A rounded rectangle draws one ring (section 8), a droplet two (section
/// 4.2), and a text input one with no gap, which goes with an accent border
/// (section 8).
pub fn focus_rings(shape: FocusShape, tokens: &Tokens) -> Vec<Ring> {
    let resolve = |token: FocusRing| Ring {
        width: token.width,
        gap: token.gap,
        color: to_rgba(tokens.accent.with_opacity(token.opacity)),
    };
    match shape {
        FocusShape::Rectangle => {
            let FocusToken {
                ring, width, gap, ..
            } = tokens.focus;
            vec![Ring {
                width,
                gap,
                color: to_rgba(ring),
            }]
        }
        FocusShape::Droplet => {
            let DropletFocus { ring, halo } = tokens.meniscus().droplet.focus;
            vec![resolve(ring), resolve(halo)]
        }
        FocusShape::Input => {
            let InputFocus { width, opacity } = tokens.controls.input_focus;
            vec![resolve(FocusRing {
                width,
                gap: 0.,
                opacity,
            })]
        }
    }
}

/// The room keyboard focus needs around a control of `shape` in px: the
/// reach of its outermost ring, and one pixel for that ring's soft edge.
///
/// A ring is drawn outside its control and takes no room in the layout. A
/// container that clips its contents, such as a scrolling list, keeps this
/// much padding around its controls so the ring of one at its edge shows
/// whole.
pub fn focus_room(shape: FocusShape, tokens: &Tokens) -> f32 {
    reach(&focus_rings(shape, tokens)) + 1.
}

/// Move the edge at which `container` clips its contents outward by the
/// [`focus_room`] of `shape`, without moving the contents: a negative margin
/// that the same padding fills.
///
/// It is for a container whose controls reach its edge, such as a scrolling
/// list of rows, where the rings would be cut. The container needs that much
/// free space around it, such as its panel's padding or the gap to its
/// neighbours, and a size that comes from its flex container, not a fixed
/// one.
pub fn ring_room<E: Styled>(container: E, shape: FocusShape, tokens: &Tokens) -> E {
    let room = px(focus_room(shape, tokens));
    container.m(-room).p(room)
}

/// Make `container`, which scrolls, bring a control into view when the
/// keyboard reaches it. `scroll` is the handle the view keeps for the
/// container.
///
/// Call it before the container's children are added: the element that
/// names the container must paint before them. It becomes the container's
/// first child, so the children's indexes in `scroll` start at 1.
pub fn reveal_focus(container: Stateful<Div>, scroll: &ScrollHandle) -> Stateful<Div> {
    let handle = scroll.clone();
    container.track_scroll(scroll).child(
        canvas(
            |_, _, _| (),
            move |_, (), window, cx| {
                cx.default_global::<Reveal>().container =
                    Some((window.window_handle(), handle.clone()));
            },
        )
        .absolute()
        .size_0(),
    )
}

/// Pure resolution of a toggle's track and knob.
pub fn switch_style(on: bool, tokens: &Tokens) -> SwitchStyle {
    let Toggle {
        width,
        height,
        inset,
        off,
    } = tokens.controls.toggle;
    let preferences = tokens.preferences();
    let droplet = tokens.meniscus().droplet;
    let knob_size = height - inset * 2.;
    // The knob is droplet-like: the top of the droplet's white body, so a
    // trace of the track shows through it. It is solid when transparency
    // is not wanted.
    let knob = if preferences.reduced_transparency || preferences.high_contrast {
        Color::white()
    } else {
        Color::white().with_opacity(droplet.gradient.top)
    };
    SwitchStyle {
        track: to_rgba(if on { tokens.accent } else { off }),
        edge: to_rgba(if preferences.high_contrast {
            tokens.fallbacks.edge
        } else {
            Color::new(0, 0, 0, 0)
        }),
        knob: to_rgba(knob),
        knob_edge: to_rgba(droplet.rim_light.hairline),
        knob_size,
        knob_offset: if on { width - inset - knob_size } else { inset },
    }
}

// endregion: --- Styles

// region:    --- Elements

/// Give `control` the keyboard focus ring of a rounded rectangle: a ring in
/// the accent that stands off the control by a gap (section 8), shown only
/// while the control has keyboard focus.
///
/// `control` must be focusable and keep a 1 px edge, and `radius` is its
/// corner radius. The ring is drawn outside the control and takes no room in
/// the layout, so a container that clips its contents needs [`focus_room`]
/// of padding around a control at its edge.
pub fn focus_ring(control: Stateful<Div>, radius: f32, tokens: &Tokens) -> Stateful<Div> {
    keyboard_focus(control, FocusShape::Rectangle, radius, tokens)
}

/// Give `control`, a droplet, its keyboard focus: a ring that stands off it
/// and a softer ring outside that one (section 4.2).
///
/// It asks of `control` what [`focus_ring`] asks.
pub fn droplet_focus(control: Stateful<Div>, radius: f32, tokens: &Tokens) -> Stateful<Div> {
    keyboard_focus(control, FocusShape::Droplet, radius, tokens)
}

/// A text input's paper field. `focused` says whether the input inside it
/// has the keyboard, and then the field draws an accent border and the
/// input's ring, which starts at the field's edge (sections 7 and 8).
///
/// The caller adds the input, without an appearance of its own, as a child.
pub fn field(focused: bool, tokens: &Tokens) -> Div {
    let radius = tokens.radii.field;
    div()
        .flex_shrink_0()
        .rounded(px(radius))
        .bg(to_rgba(tokens.paper.background))
        .text_color(to_rgba(tokens.paper.text))
        .border_1()
        .border_color(if focused {
            to_rgba(tokens.focus.color)
        } else {
            bar_edge(tokens)
        })
        .when(focused, |field| {
            field.child(rings(
                focus_rings(FocusShape::Input, tokens),
                radius,
                |_| true,
            ))
        })
}

/// A ghost control: a tool or secondary action on frost, with no fill until
/// hover. In [`ControlState::Selected`] it is a selected row or tab and
/// draws the hug.
///
/// The caller adds the label, the click handler, and, for a row or tab, its
/// role and `aria_selected`.
pub fn ghost(id: impl Into<SharedString>, tokens: &Tokens, state: ControlState) -> Stateful<Div> {
    let id = id.into();
    let (fill, edge, ink) = ghost_style(state, tokens);
    let (hovered, _, _) = ghost_style(ControlState::Hovered, tokens);
    let (pressed, _, _) = ghost_style(ControlState::Pressed, tokens);
    let selected = state == ControlState::Selected;
    let enabled = state != ControlState::Disabled;
    // The hug takes the chip radius (section 6.3, study 5).
    let radius = if selected {
        tokens.radii.chip
    } else {
        tokens.radii.button
    };
    let control = div()
        .id(ElementId::from(id.clone()))
        .debug_selector(move || id.to_string())
        .min_h(px(tokens.controls.target))
        .px_2()
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(radius))
        .bg(fill)
        .text_color(ink)
        .text_size(px(LABEL))
        .border_1()
        .border_color(edge.unwrap_or(fill))
        .when(selected, |control| control.font_weight(FontWeight::BOLD))
        .when(enabled && !selected, |control| {
            control
                .hover(move |style| style.bg(hovered))
                .active(move |style| style.bg(pressed))
        });
    if enabled {
        focus_ring(
            control.cursor_pointer().focusable().tab_index(0),
            radius,
            tokens,
        )
    } else {
        control
    }
}

/// A toggle's pill track and droplet knob, for a control that flips a state.
///
/// It is the picture only. [`toggle`] is the whole control, and a control of
/// another material that flips a state adds this as its last child and
/// exposes `Role::Switch` with `aria_toggled`.
pub fn switch(on: bool, tokens: &Tokens) -> Div {
    let Toggle { width, height, .. } = tokens.controls.toggle;
    let SwitchStyle {
        track,
        edge,
        knob,
        knob_edge,
        knob_size,
        knob_offset,
    } = switch_style(on, tokens);
    div()
        .flex_shrink_0()
        .w(px(width))
        .h(px(height))
        .rounded(px(height / 2.))
        .bg(track)
        .border_1()
        .border_color(edge)
        .flex()
        .items_center()
        .child(
            div()
                .size(px(knob_size))
                .ml(px(knob_offset - EDGE))
                .rounded(px(knob_size / 2.))
                .bg(knob)
                .border_1()
                .border_color(knob_edge)
                .shadow(contact_shadow(tokens)),
        )
}

/// A toggle: one on/off setting as a ghost row that holds its label and its
/// pill track. The caller adds the click handler, which flips the setting.
pub fn toggle(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
    tokens: &Tokens,
) -> Stateful<Div> {
    let label = label.into();
    ghost(id, tokens, ControlState::Resting)
        .w_full()
        .gap_2()
        .role(Role::Switch)
        .aria_label(label.clone())
        .aria_toggled(toggled(on))
        .child(div().flex_1().min_w(px(0.)).truncate().child(label))
        .child(switch(on, tokens))
}

/// The assistive-technology state of something that is on or off, or chosen
/// or not.
pub fn toggled(on: bool) -> Toggled {
    if on { Toggled::True } else { Toggled::False }
}

/// The group of a segmented control, which picks one of a few. The caller
/// adds one [`segment`] for each choice.
pub fn segmented(id: impl Into<ElementId>, tokens: &Tokens) -> Stateful<Div> {
    let Segmented { padding } = tokens.controls.segmented;
    let edge = if tokens.preferences().high_contrast {
        tokens.fallbacks.edge
    } else {
        tokens.hairline
    };
    div()
        .id(id)
        .role(Role::RadioGroup)
        .flex()
        .flex_shrink_0()
        .p(px(padding - EDGE))
        .rounded(px(tokens.radii.group))
        .border_1()
        .border_color(to_rgba(edge))
}

/// One choice of a [`segmented`] control. The chosen segment is a mini
/// droplet. The caller adds the click handler, which makes the choice.
pub fn segment(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    chosen: bool,
    tokens: &Tokens,
) -> Stateful<Div> {
    let id = id.into();
    let label = label.into();
    let (fill, edge, ink) = segment_style(chosen, tokens);
    let (hovered, _, _) = ghost_style(ControlState::Hovered, tokens);
    let (pressed, _, _) = ghost_style(ControlState::Pressed, tokens);
    let Segmented { padding } = tokens.controls.segmented;
    let radius = tokens.radii.concentric(tokens.radii.group, padding);
    let control = div()
        .id(ElementId::from(id.clone()))
        .debug_selector(move || id.to_string())
        .role(Role::RadioButton)
        .aria_label(label.clone())
        .aria_toggled(toggled(chosen))
        .h(px(tokens.controls.target))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(radius))
        .bg(fill)
        .text_color(ink)
        .text_size(px(LABEL))
        .border_1()
        .border_color(edge.unwrap_or(fill))
        .cursor_pointer()
        .focusable()
        .tab_index(0)
        .when(chosen, |control| {
            control
                .font_weight(FontWeight::BOLD)
                .shadow(contact_shadow(tokens))
        })
        .when(!chosen, |control| {
            control
                .hover(move |style| style.bg(hovered))
                .active(move |style| style.bg(pressed))
        })
        .child(label);
    focus_ring(control, radius, tokens)
}

// endregion: --- Elements

// region:    --- Support

/// Give `control` the rings of `shape`, shown only while it has keyboard
/// focus.
fn keyboard_focus(
    control: Stateful<Div>,
    shape: FocusShape,
    radius: f32,
    tokens: &Tokens,
) -> Stateful<Div> {
    control
        .focus_visible(|style| style.text_bg(FOCUS_MARK))
        .child(rings(focus_rings(shape, tokens), radius, |window| {
            window.text_style().background_color == Some(FOCUS_MARK)
        }))
}

/// How far the outermost of `rings` reaches from its control's edge in px.
fn reach(rings: &[Ring]) -> f32 {
    rings
        .iter()
        .map(|ring| ring.gap + ring.width)
        .fold(0., f32::max)
}

/// Pure resolution of where `rings` are painted on `canvas`, the bounds of a
/// control grown by the reach of its outermost ring.
///
/// A ring's corner follows the control's, `radius`, and never exceeds half
/// the ring's shorter side. GPUI paints a quad's radius as given, and a pill
/// names a radius far larger than itself, which would leave the ring without
/// a drawn outline.
fn ring_quads(canvas: Bounds<Pixels>, radius: f32, rings: &[Ring]) -> Vec<RingQuad> {
    let outermost = reach(rings);
    rings
        .iter()
        .map(|ring| {
            let reach = ring.gap + ring.width;
            let bounds = canvas.inset(px(outermost - reach));
            let fits = bounds.size.width.min(bounds.size.height) / 2.;
            RingQuad {
                bounds,
                radius: px(radius + reach).min(fits),
                width: px(ring.width),
                color: ring.color,
            }
        })
        .collect()
}

/// The element that draws `rings` around its parent, a control with a 1 px
/// edge and corners of `radius`, in the frames where `shown` holds. Those
/// are the frames in which its control has the keyboard, so it also brings
/// the control into view.
fn rings(
    rings: Vec<Ring>,
    radius: f32,
    shown: impl Fn(&Window) -> bool + 'static,
) -> impl IntoElement {
    // An absolute child is placed inside its parent's edge.
    let outset = px(-(reach(&rings) + EDGE));
    canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            if !shown(window) {
                return;
            }
            reveal(bounds, window, cx);
            for ring in ring_quads(bounds, radius, &rings) {
                window.paint_quad(quad(
                    ring.bounds,
                    Corners::all(ring.radius),
                    transparent_black(),
                    ring.width,
                    ring.color,
                    BorderStyle::default(),
                ));
            }
        },
    )
    .absolute()
    .top(outset)
    .bottom(outset)
    .left(outset)
    .right(outset)
}

/// Scroll the container that is being painted so that `target`, the focused
/// control with its rings, is inside it. It acts once for each control the
/// keyboard reaches, and only on a control that the container holds.
fn reveal(target: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let focused = window.focused(cx).map(|handle| handle.downgrade());
    let reveal = cx.default_global::<Reveal>();
    if reveal.revealed == focused {
        return;
    }
    reveal.revealed = focused;
    let Some((owner, scroll)) = reveal.container.clone() else {
        return;
    };
    let viewport = scroll.bounds();
    // What the container holds is clipped to it. A control painted after
    // the container, beside it, is not.
    let clip = window.content_mask().bounds;
    let slack = px(0.5);
    let held = owner == window.window_handle()
        && clip.left() >= viewport.left() - slack
        && clip.right() <= viewport.right() + slack
        && clip.top() >= viewport.top() - slack
        && clip.bottom() <= viewport.bottom() + slack;
    if !held {
        return;
    }
    let Some(shift) = scroll_shift(
        f32::from(target.top()),
        f32::from(target.bottom()),
        f32::from(viewport.top()),
        f32::from(viewport.bottom()),
    ) else {
        return;
    };
    let offset = scroll.offset();
    let y = (offset.y + px(shift)).clamp(-scroll.max_offset().y, px(0.));
    if y != offset.y {
        scroll.set_offset(point(offset.x, y));
        // The contents were placed before this ran, so the move shows in the
        // next frame.
        window.defer(cx, |window, _| window.refresh());
    }
}

/// How far a scrolling container moves its contents, in px, to bring the
/// span from `top` to `bottom` inside its view from `view_top` to
/// `view_bottom`. Positive moves them down. `None` when the span is inside.
/// A span taller than the view is placed at its top.
fn scroll_shift(top: f32, bottom: f32, view_top: f32, view_bottom: f32) -> Option<f32> {
    if top >= view_top && bottom <= view_bottom {
        None
    } else if top < view_top || bottom - top > view_bottom - view_top {
        Some(view_top - top)
    } else {
        Some(view_bottom - bottom)
    }
}

/// The droplet's contact shadow, the tight one that seats a knob or a mini
/// droplet on its track. A Gaussian of σ spreads about 2σ.
fn contact_shadow(tokens: &Tokens) -> Vec<BoxShadow> {
    let layer = tokens.meniscus().droplet.shadow.contact;
    vec![BoxShadow {
        color: to_rgba(layer.color).into(),
        offset: point(px(0.), px(layer.y)),
        blur_radius: px(layer.sigma * 2.),
        spread_radius: px(0.),
        inset: false,
    }]
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::theme::Preferences;
    use crate::theme::color::{MIN_TEXT_CONTRAST, Opacity};
    use crate::theme::materials::to_color;
    use gpui_kit::size;

    /// A fill as it shows on this surface's frost over the darkest backdrop.
    fn on_frost(fill: Rgba, tokens: &Tokens) -> Color {
        to_color(fill).over(tokens.frost.background.over(Color::black()))
    }

    #[test]
    fn test_theme_controls_ghost_style_resting_has_no_fill_until_hover() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();

        // -- Exec
        let (resting, edge, ink) = ghost_style(ControlState::Resting, &tokens);
        let (hovered, _, _) = ghost_style(ControlState::Hovered, &tokens);
        let (pressed, _, _) = ghost_style(ControlState::Pressed, &tokens);

        // -- Check
        assert_eq!(resting.a, 0.);
        assert_eq!(edge, None);
        assert_eq!(to_color(ink), tokens.frost.text);
        assert!(hovered.a > 0.);
        assert_ne!(hovered, pressed);

        Ok(())
    }

    #[test]
    fn test_theme_controls_ghost_style_focused_changes_no_colour_and_selected_does() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let resting = ghost_style(ControlState::Resting, &tokens);

        // -- Exec
        let focused = ghost_style(ControlState::Focused, &tokens);
        let selected = ghost_style(ControlState::Selected, &tokens);

        // -- Check
        // Focus is the ring alone. Selection is the hug, its border, and
        // its ink, so the two never look alike.
        assert_eq!(focused, resting);
        assert_ne!(selected.0, focused.0);
        assert_ne!(selected.1, focused.1);
        assert_ne!(selected.2, focused.2);
        assert_eq!(to_color(selected.2), tokens.accent_ink);

        Ok(())
    }

    #[test]
    fn test_theme_controls_ghost_style_text_reads_in_every_enabled_state_on_frost() -> Result<()> {
        // -- Exec & Check
        for preferences in [
            Preferences::default(),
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
            for state in [
                ControlState::Resting,
                ControlState::Hovered,
                ControlState::Focused,
                ControlState::Selected,
                ControlState::Pressed,
            ] {
                let (fill, _, ink) = ghost_style(state, &tokens);
                let ratio = to_color(ink).contrast_ratio(on_frost(fill, &tokens));
                assert!(ratio >= MIN_TEXT_CONTRAST, "{state:?}: {ratio:.2}");
            }
        }

        Ok(())
    }

    #[test]
    fn test_theme_controls_focus_rings_draws_each_shape_as_meniscus_says() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let accent = |percent| to_rgba(tokens.accent.with_opacity(Opacity::from_percent(percent)));
        let ring = |width, gap, percent| Ring {
            width,
            gap,
            color: accent(percent),
        };

        // -- Exec & Check
        // Section 8: a 2 px accent ring at 60% with a 3 px gap.
        assert_eq!(
            focus_rings(FocusShape::Rectangle, &tokens),
            [ring(2., 3., 60)]
        );
        // Section 4.2: a 2 px ring at 65% with a 3.5 px gap, plus a softer
        // 2 px ring at 18% with a 6 px gap.
        assert_eq!(
            focus_rings(FocusShape::Droplet, &tokens),
            [ring(2., 3.5, 65), ring(2., 6., 18)]
        );
        // Section 8: a 3 px ring at 35%, which starts at the input's edge.
        assert_eq!(focus_rings(FocusShape::Input, &tokens), [ring(3., 0., 35)]);

        Ok(())
    }

    #[test]
    fn test_theme_controls_ring_quads_pill_draws_rings_that_fit_their_bounds() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let rings = focus_rings(FocusShape::Droplet, &tokens);
        // A primary button: a pill 90 px wide and 28 px tall, whose radius
        // names far more than it has.
        let control = Bounds::new(point(px(40.), px(60.)), size(px(90.), px(28.)));
        let pill = crate::theme::materials::radius(MaterialType::Droplet, &tokens);
        assert!(pill > 28.);

        // -- Exec
        let quads = ring_quads(control.dilate(px(reach(&rings))), pill, &rings);

        // -- Check
        assert_eq!(quads.len(), 2);
        for (quad, ring) in quads.iter().zip(&rings) {
            // The ring stands its gap and width off the control.
            assert_eq!(quad.bounds, control.dilate(px(ring.gap + ring.width)));
            // Its outline has a size: a width, and a radius that fits. A
            // radius beyond half the height would draw nothing.
            assert!(quad.width > px(0.));
            assert_eq!(quad.radius, quad.bounds.size.height / 2.);
            assert!(quad.radius * 2. <= quad.bounds.size.width);
            assert!(quad.color.a > 0.);
        }

        Ok(())
    }

    #[test]
    fn test_theme_controls_ring_quads_rounded_rectangle_keeps_concentric_corners() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let rings = focus_rings(FocusShape::Rectangle, &tokens);
        let control = Bounds::new(point(px(0.), px(0.)), size(px(120.), px(28.)));

        // -- Exec
        let quads = ring_quads(control.dilate(px(reach(&rings))), 9., &rings);

        // -- Check
        // The ring's corner is the control's radius plus the ring's reach.
        let [quad] = quads.as_slice() else {
            return Err("a rounded rectangle should draw one ring".into());
        };
        assert_eq!(quad.radius, px(14.));
        assert_eq!(quad.bounds, control.dilate(px(5.)));

        Ok(())
    }

    #[test]
    fn test_theme_controls_scroll_shift_brings_a_hidden_span_into_view() -> Result<()> {
        // -- Exec & Check
        // Inside the view: nothing moves.
        assert_eq!(scroll_shift(110., 140., 100., 300.), None);
        // Below it: the contents move up until the span's bottom is in.
        assert_eq!(scroll_shift(290., 330., 100., 300.), Some(-30.));
        // Above it: they move down until its top is in.
        assert_eq!(scroll_shift(80., 120., 100., 300.), Some(20.));
        // Taller than the view: its top is what shows.
        assert_eq!(scroll_shift(150., 400., 100., 300.), Some(-50.));

        Ok(())
    }

    #[test]
    fn test_theme_controls_focus_room_holds_the_outermost_ring() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();

        // -- Exec & Check
        for shape in [
            FocusShape::Rectangle,
            FocusShape::Droplet,
            FocusShape::Input,
        ] {
            let room = focus_room(shape, &tokens);
            for ring in focus_rings(shape, &tokens) {
                assert!(room > ring.gap + ring.width, "{shape:?}");
            }
        }
        assert_eq!(focus_room(FocusShape::Rectangle, &tokens), 6.);
        assert_eq!(focus_room(FocusShape::Droplet, &tokens), 9.);

        Ok(())
    }

    #[test]
    fn test_theme_controls_ghost_style_high_contrast_draws_the_edge() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::new(
            Default::default(),
            Preferences {
                high_contrast: true,
                ..Preferences::default()
            },
        );

        // -- Exec
        let (_, edge, _) = ghost_style(ControlState::Resting, &tokens);

        // -- Check
        assert_eq!(edge, Some(to_rgba(tokens.fallbacks.edge)));

        Ok(())
    }

    #[test]
    fn test_theme_controls_segment_style_chosen_is_a_mini_droplet_and_reads() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();

        // -- Exec
        let (fill, edge, ink) = segment_style(true, &tokens);
        let (other, other_edge, other_ink) = segment_style(false, &tokens);

        // -- Check
        assert_eq!(to_color(fill), tokens.droplet.background);
        assert!(edge.is_some());
        assert_eq!(to_color(ink), tokens.accent_ink);
        assert!(to_color(ink).contrast_ratio(on_frost(fill, &tokens)) >= MIN_TEXT_CONTRAST);
        assert_eq!(other.a, 0.);
        assert_eq!(other_edge, None);
        assert_ne!(other_ink, ink);

        Ok(())
    }

    #[test]
    fn test_theme_controls_switch_style_on_fills_the_track_and_moves_the_knob() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let Toggle { width, height, .. } = tokens.controls.toggle;

        // -- Exec
        let (on, off) = (switch_style(true, &tokens), switch_style(false, &tokens));

        // -- Check
        // Two signals: the accent fill and where the knob is.
        assert_eq!(to_color(on.track), tokens.accent);
        assert_ne!(on.track, off.track);
        assert!(on.knob_offset > off.knob_offset);
        for style in [on, off] {
            assert!(style.knob_offset >= 0.);
            assert!(style.knob_offset + style.knob_size <= width);
            assert!(style.knob_size < height);
        }
        // The track fits in a target.
        assert!(height <= tokens.controls.target);

        Ok(())
    }

    #[test]
    fn test_theme_controls_switch_style_solid_preferences_draw_a_solid_knob() -> Result<()> {
        // -- Exec & Check
        assert!(switch_style(true, &Tokens::default()).knob.a < 1.);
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
            assert_eq!(switch_style(true, &tokens).knob.a, 1.);
        }

        Ok(())
    }
}

// endregion: --- Tests
