//! Tooltips: one line of dark frost on a layer surface of its own.
//!
//! [`attach`] gives a control of the bar or the dock its tooltip, and
//! [`Tooltips`] holds the one tooltip the shell shows. The tooltip is a
//! layer surface, so the surface of the control it describes never clips it:
//! it opens under the bar and over the dock, centred on its control. It
//! takes no keyboard focus and no pointer input.
//!
//! A tooltip closes when its trigger is pressed or unhovered, when the
//! trigger's surface closes, and when that surface draws a frame without
//! the trigger. It also closes the moment a panel, the launcher, the
//! overview, or clipboard history opens, however that was opened (HIG 5.4):
//! its view observes the shell and leaves as soon as
//! [`ShellApp::tooltip_blocked`] holds.
//!
//! A trigger learns that the pointer rests on it through [`on_pointer`],
//! from pointer motion and not from GPUI's hover state.
//!
//! It fades in with a short rise (design language 7), and under reduced
//! motion it crossfades in place (6.5).

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, DisplayId, Div, Entity, IntoElement, Pixels, Render,
    SharedString, Size, Stateful, Subscription, TextRun, Window, WindowBackgroundAppearance,
    WindowBounds, WindowOptions, WindowTextSystem, canvas, div, layer_shell, prelude::*, px, size,
};

use crate::theme::{CubicBezier, Tokens, materials};
use crate::ui::bar;
use crate::ui::shell::{DeferredWindowRequest, ShellApp, defer_window_open};

/// The layer-shell namespace of a tooltip.
pub(in crate::ui) const NAMESPACE: &str = "rshell-tooltip";

/// The tooltip the shell shows or waits to show. There is at most one.
#[derive(Default)]
pub(in crate::ui) struct Tooltips {
    /// The trigger the pointer rests on: its surface, and its id there. It
    /// stays after the trigger is pressed, so the tooltip that the press
    /// closed does not come back until the pointer has left.
    target: Option<(AnyWindowHandle, SharedString)>,

    /// Counts every change of the target, so a dwell that ends after the
    /// pointer has left its trigger opens nothing.
    generation: u64,

    /// While the target's surface draws a frame that paints a trigger:
    /// whether it has painted the target.
    drawn: Option<bool>,
    window: Option<AnyWindowHandle>,
    request: Option<DeferredWindowRequest>,
}

/// A view whose controls carry tooltips: the bar or the dock.
pub(in crate::ui) trait Host: Sized + 'static {
    /// The edge of its output the view's surface is on.
    fn edge(&self) -> Edge;

    /// Run `update` on the shell, which owns the tooltip.
    fn update_shell(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut ShellApp, &mut Context<ShellApp>),
    );
}

/// The edge of the output a trigger's surface is on, which decides the side
/// its tooltip opens on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::ui) enum Edge {
    /// The bar, across the top: the tooltip opens under it.
    Top,

    /// The dock, centred `margin` px above the bottom: the tooltip opens
    /// over it.
    Bottom { margin: f32 },
}

/// A trigger's place on its output, taken when the pointer enters it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Anchor {
    display_id: DisplayId,
    output: Size<Pixels>,

    /// The trigger's horizontal centre, from the left edge of the output.
    center: Pixels,

    /// The edge of the trigger's surface the tooltip opens from, from the
    /// top of the output: the bar's bottom edge or the dock's top edge.
    edge: Pixels,

    /// Whether the tooltip opens over that edge instead of under it.
    above: bool,
}

/// How a tooltip appears, from the motion tokens and the reduced-motion
/// preference.
#[derive(Clone, Copy)]
struct Entrance {
    /// The fade, or the crossfade that replaces it under reduced motion.
    duration: Duration,
    rise: f32,
    ease: CubicBezier,
    reduced: bool,
}

/// Where the tooltip's card is drawn: how far under its resting place in px,
/// and its opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    offset: f32,
    opacity: f32,
}

/// The root view of a tooltip's surface.
struct Tooltip {
    shell: Entity<ShellApp>,
    label: SharedString,

    /// The size of the card. The surface is larger by the rise on each side.
    card: Size<Pixels>,

    /// When the first frame was drawn, which starts the fade.
    started: Option<Instant>,

    /// The viewport and surface size of the last resize request, so a
    /// compositor that keeps another size is asked once.
    sized: Option<(Size<Pixels>, Size<Pixels>)>,
    _observe: Subscription,
}

/// A tooltip drawn by GPUI inside the surface of a frost panel.
struct Inline {
    label: SharedString,
    card: Size<Pixels>,
    tokens: Box<Tokens>,
}

// region:    --- Attach

/// Give `control` a tooltip that says `label`. `id` names the control on its
/// surface.
pub(in crate::ui) fn attach<V: Host>(
    control: Stateful<Div>,
    id: impl Into<SharedString>,
    label: String,
    cx: &Context<V>,
) -> Stateful<Div> {
    let id = id.into();
    let selector = id.clone();
    let bounds = Rc::new(Cell::new(None));
    let laid_out = bounds.clone();
    let host = cx.weak_entity();
    let painted = id.clone();
    let control = control
        .debug_selector(move || format!("tooltip-trigger-{selector}"))
        // The canvas is out of the control's flow and draws nothing. It
        // takes the control's bounds, so the tooltip is centred on it, and
        // tells the shell of every frame that paints the control.
        .child(
            canvas(
                move |bounds, _, _| laid_out.set(Some(bounds)),
                move |_, _, window, cx| {
                    let surface = window.window_handle();
                    let _ = host.update(cx, |host, cx| {
                        host.update_shell(cx, |shell, cx| {
                            shell.count_trigger(surface, &painted, cx);
                        });
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_any_mouse_down(cx.listener({
            let id = id.clone();
            move |host, _, window, cx| {
                let target = (window.window_handle(), id.clone());
                host.update_shell(cx, |shell, cx| shell.press_tooltip(target, cx));
            }
        }));
    on_pointer(
        control,
        cx,
        {
            let id = id.clone();
            move |host: &mut V, window, cx| {
                let target = (window.window_handle(), id.clone());
                let edge = host.edge();
                let center = bounds
                    .get()
                    .map_or(window.mouse_position().x, |bounds: Bounds<Pixels>| {
                        bounds.center().x
                    });
                host.update_shell(cx, |shell, cx| {
                    if shell.tooltips.target.as_ref() != Some(&target)
                        && let Some(anchor) = Anchor::new(center, edge, window, cx, shell)
                    {
                        shell.schedule_tooltip(target, label.clone(), anchor, cx);
                    }
                });
            }
        },
        move |host: &mut V, window, cx| {
            let target = (window.window_handle(), id.clone());
            host.update_shell(cx, |shell, cx| shell.leave_tooltip(&target, cx));
        },
    )
}

/// Tell a view when the pointer is over `control`: `moved` runs for every
/// motion of the pointer over the control, and `left` when the pointer has
/// moved off it or has left its surface.
///
/// Only the end of a hover is taken from GPUI. Once the pointer has left a
/// surface, GPUI still tests hover against the pointer's last position
/// there, so a control the pointer left through reports hover again on the
/// surface's next frame. `left` can run without a `moved` before it.
pub(in crate::ui) fn on_pointer<V: 'static>(
    control: Stateful<Div>,
    cx: &Context<V>,
    moved: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    left: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Stateful<Div> {
    control
        .on_mouse_move(cx.listener(move |view, _, window, cx| moved(view, window, cx)))
        .on_hover(cx.listener(move |view, hovered: &bool, window, cx| {
            if !*hovered {
                left(view, window, cx);
            }
        }))
}

/// A tooltip that says `label`, drawn by GPUI's `tooltip` inside the surface
/// of a frost panel, which is large enough to show it whole.
pub(in crate::ui) fn inline(label: String, tokens: &Tokens, cx: &mut App) -> gpui_kit::AnyView {
    let label = SharedString::from(label);
    let card = card_size(&label, tokens, None, cx);
    cx.new(|_| Inline {
        label,
        card,
        tokens: Box::new(tokens.clone()),
    })
    .into()
}

impl Host for ShellApp {
    fn edge(&self) -> Edge {
        Edge::Top
    }

    fn update_shell(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut ShellApp, &mut Context<ShellApp>),
    ) {
        update(self, cx);
    }
}

// endregion: --- Attach

// region:    --- ShellApp

impl ShellApp {
    /// Whether a surface is open, or waiting to open, that a tooltip must
    /// not cover: a panel, the launcher, the overview, clipboard history, or
    /// the workspace drag pane.
    pub(in crate::ui) fn tooltip_blocked(&self) -> bool {
        self.system_menu_window.is_some()
            || self.system_menu_request.is_some()
            || self.launcher_visible()
            || self.overview_visible()
            || self.overview_window_request.is_some()
            || self.clipboard_window.is_some()
            || self.clipboard_window_request.is_some()
            || self.workspace_drag.window().is_some()
    }

    /// Close the tooltip, and forget the trigger the pointer rests on.
    pub(in crate::ui) fn close_tooltip(&mut self, cx: &mut Context<Self>) {
        self.tooltips.generation = self.tooltips.generation.wrapping_add(1);
        self.tooltips.target = None;
        self.tooltips.drawn = None;
        if let Some(request) = self.tooltips.request.take() {
            request.cancel();
        }
        if let Some(window) = self.tooltips.window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Close the tooltip of a trigger on `surface`, which is closing.
    pub(in crate::ui) fn close_tooltip_of(
        &mut self,
        surface: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self
            .tooltips
            .target
            .as_ref()
            .is_some_and(|(owner, _)| *owner == surface)
        {
            self.close_tooltip(cx);
        }
    }

    /// A frame of `surface` painted the trigger `id`. A tooltip belongs to
    /// one control, so once a frame of its trigger's surface is over without
    /// having painted that trigger, the tooltip closes. Nothing else would
    /// close it: GPUI ends no hover for a control that is gone.
    ///
    /// The triggers of a frame do the counting, so a frame that paints no
    /// trigger at all is not counted.
    fn count_trigger(
        &mut self,
        surface: AnyWindowHandle,
        id: &SharedString,
        cx: &mut Context<Self>,
    ) {
        let Some((owner, target)) = &self.tooltips.target else {
            return;
        };
        if *owner != surface {
            return;
        }
        let painted = target == id;
        match &mut self.tooltips.drawn {
            Some(drawn) => *drawn |= painted,
            // The first trigger of the frame: look again once the frame is
            // over, which is when GPUI runs what the frame deferred.
            None => {
                self.tooltips.drawn = Some(painted);
                let generation = self.tooltips.generation;
                let shell = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.tooltips.generation == generation
                            && shell.tooltips.drawn.take() == Some(false)
                        {
                            shell.close_tooltip(cx);
                        }
                    });
                });
            }
        }
    }

    /// `target` was pressed: close its tooltip, and keep it away while the
    /// pointer stays on the trigger.
    fn press_tooltip(&mut self, target: (AnyWindowHandle, SharedString), cx: &mut Context<Self>) {
        self.close_tooltip(cx);
        self.tooltips.target = Some(target);
    }

    /// The pointer left `target`. Another trigger's tooltip stays.
    fn leave_tooltip(&mut self, target: &(AnyWindowHandle, SharedString), cx: &mut Context<Self>) {
        if self.tooltips.target.as_ref() == Some(target) {
            self.close_tooltip(cx);
        }
    }

    /// The pointer came to rest on `target`: close any other tooltip, and
    /// show this one once the pointer has stayed for the tooltip delay.
    fn schedule_tooltip(
        &mut self,
        target: (AnyWindowHandle, SharedString),
        label: String,
        anchor: Anchor,
        cx: &mut Context<Self>,
    ) {
        self.close_tooltip(cx);
        self.tooltips.target = Some(target);
        let generation = self.tooltips.generation;
        let delay = self.tokens.motion.tooltip_delay;
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(delay).await;
            let _ = weak.update(cx, |shell, cx| {
                if shell.tooltips.generation == generation && !shell.tooltip_blocked() {
                    shell.open_tooltip(label.into(), anchor, cx);
                }
            });
        })
        .detach();
    }

    fn open_tooltip(&mut self, label: SharedString, anchor: Anchor, cx: &mut Context<Self>) {
        let rise = self.tokens.motion.tooltip.rise;
        let widest = f32::from(anchor.output.width) - 2. * rise;
        let card = card_size(&label, &self.tokens, Some(widest), cx);
        let surface = anchor.surface(card, &self.tokens);
        // The tooltip's tint is checked against what is behind its card.
        self.backdrops
            .set_card_inset(NAMESPACE, [rise.round() as i32; 4]);
        let request = DeferredWindowRequest::default();
        self.tooltips.request = Some(request.clone());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(surface)),
            titlebar: None,
            focus: false,
            display_id: Some(anchor.display_id),
            window_background: WindowBackgroundAppearance::Transparent,
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Overlay,
                anchor: layer_shell::Anchor::TOP | layer_shell::Anchor::LEFT,
                // The origin is relative to the output, the bar's space
                // included.
                exclusive_zone: Some(px(-1.)),
                margin: Some((surface.origin.y, px(0.), px(0.), surface.origin.x)),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        let shell = cx.entity();
        defer_window_open(
            cx,
            request,
            "tooltip",
            options,
            move |window, cx| {
                // A tooltip is never a pointer target, so the pointer stays
                // over its trigger and a click reaches what is below.
                window.set_input_region(Some(&[]));
                cx.new(|cx| Tooltip {
                    _observe: cx.observe(&shell, Tooltip::shell_changed),
                    shell,
                    label,
                    card,
                    started: None,
                    sized: None,
                })
            },
            |shell, handle| {
                shell.tooltips.request = None;
                shell.tooltips.window = Some(handle);
            },
            |shell| shell.tooltips.request = None,
        );
    }
}

// endregion: --- ShellApp

// region:    --- Anchor

impl Anchor {
    /// The place of a trigger whose centre is `center` px across `window`,
    /// a surface on `edge` of its output.
    fn new(
        center: Pixels,
        edge: Edge,
        window: &Window,
        cx: &App,
        shell: &ShellApp,
    ) -> Option<Self> {
        let display = window.display(cx)?;
        let output = shell.logical_display_size(&*display);
        let surface = window.viewport_size();
        Some(match edge {
            // The bar spans its output from the left edge.
            Edge::Top => Self {
                display_id: display.id(),
                output,
                center,
                edge: px(bar::BAR_HEIGHT),
                above: false,
            },
            // The compositor centres the dock on its output.
            Edge::Bottom { margin } => Self {
                display_id: display.id(),
                output,
                center: (output.width - surface.width) / 2. + center,
                edge: output.height - px(margin) - surface.height,
                above: true,
            },
        })
    }

    /// The tooltip's surface on the output for a card of `card` px: the card
    /// a gap away from its trigger's surface and centred on the trigger as
    /// far as the output allows, with the rise around it on each side.
    fn surface(&self, card: Size<Pixels>, tokens: &Tokens) -> Bounds<Pixels> {
        let gap = px(tokens.meniscus().tooltip.gap);
        let rise = px(tokens.motion.tooltip.rise);
        let left = (self.center - card.width / 2.)
            .clamp(rise, (self.output.width - card.width - rise).max(rise));
        let top = if self.above {
            self.edge - gap - card.height
        } else {
            self.edge + gap
        };
        Bounds::new(
            gpui_kit::point(left.round() - rise, top.round() - rise),
            size(card.width + rise * 2., card.height + rise * 2.),
        )
    }
}

// endregion: --- Anchor

// region:    --- Entrance

impl Entrance {
    fn new(tokens: &Tokens) -> Self {
        let motion = tokens.motion;
        let reduced = tokens.preferences().reduced_motion;
        Self {
            duration: if reduced {
                motion.reduced
            } else {
                motion.tooltip.fade
            },
            rise: motion.tooltip.rise,
            ease: motion.ease_out,
            reduced,
        }
    }

    /// How far the tooltip has appeared `elapsed` after its first frame: 0
    /// unseen, 1 in place.
    fn presence(&self, elapsed: Duration) -> f32 {
        if self.duration.is_zero() {
            return 1.;
        }
        (elapsed.as_secs_f32() / self.duration.as_secs_f32()).min(1.)
    }

    /// The pose at `presence`. The tooltip fades in while it rises into
    /// place. Under reduced motion it stays in place and crossfades.
    fn pose(&self, presence: f32) -> Pose {
        if self.reduced {
            return Pose {
                offset: 0.,
                opacity: presence,
            };
        }
        let eased = self.ease.ease(presence);
        Pose {
            offset: self.rise * (1. - eased),
            opacity: eased,
        }
    }
}

// endregion: --- Entrance

// region:    --- Tooltip

impl Tooltip {
    /// The shell changed: leave if a surface opened that the tooltip must
    /// not cover, and draw again otherwise, since the tokens may have moved.
    fn shell_changed(&mut self, shell: Entity<ShellApp>, cx: &mut Context<Self>) {
        if shell.read(cx).tooltip_blocked() {
            cx.defer(move |cx| shell.update(cx, |shell, cx| shell.close_tooltip(cx)));
        } else {
            cx.notify();
        }
    }
}

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.shell.read(cx).surface_tokens(NAMESPACE, None, window);
        let entrance = Entrance::new(&tokens);
        let now = Instant::now();
        let started = *self.started.get_or_insert(now);
        let presence = entrance.presence(now.saturating_duration_since(started));
        if presence < 1. {
            window.request_animation_frame();
        }
        let pose = entrance.pose(presence);

        let rise = px(entrance.rise);
        let surface = size(self.card.width + rise * 2., self.card.height + rise * 2.);
        let viewport = window.viewport_size();
        if self.sized != Some((viewport, surface)) {
            self.sized = Some((viewport, surface));
            if surface != viewport {
                window.resize(surface);
            }
        }

        // The surface is larger than the card by the rise on each side, so
        // the compositor's blur is inset to the card. It is asked for only
        // once the card is in place, because the blur region does not move.
        if presence == 1. && viewport == surface {
            window.set_client_inset(rise);
            window.set_client_corner_radii(px(corner_radius(&tokens)).into());
            window.set_background_appearance(materials::glass_window_background(&tokens));
        } else {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
        }

        div().size_full().overflow_hidden().child(
            div()
                .absolute()
                .left(rise)
                .top(rise + px(pose.offset))
                .w(self.card.width)
                .h(self.card.height)
                .opacity(pose.opacity)
                .child(card(self.label.clone(), &tokens, cx)),
        )
    }
}

impl Render for Inline {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w(self.card.width).h(self.card.height).child(card(
            self.label.clone(),
            &self.tokens,
            cx,
        ))
    }
}

// endregion: --- Tooltip

// region:    --- Support

/// The tooltip's card, which fills its parent: `label` in light ink on dark
/// frost, inside the dark frost rim. §2.3
fn card(label: SharedString, tokens: &Tokens, cx: &App) -> Div {
    let (tint, ink) = materials::dark_frost_palette(tokens);
    let rim = materials::rim_lines(
        tokens.meniscus().dark_frost.rim,
        tokens.colors.ink_inverse,
        tokens,
    );
    materials::rimmed(
        tint,
        corner_radius(tokens),
        rim,
        div()
            .id("tooltip")
            .aria_label(label.clone())
            .debug_selector(|| "tooltip".to_owned())
            .size_full()
            // The rim takes the card's outermost px.
            .px(px(tokens.meniscus().tooltip.padding - 1.))
            .flex()
            .items_center()
            .justify_center()
            .font(materials::ui_font(cx))
            .text_size(px(bar::BODY_SIZE))
            .text_color(ink)
            .child(div().min_w(px(0.)).truncate().child(label)),
    )
}

/// The radius of the card's corners: dark frost's, or half the tooltip's
/// height where that is less, so the corners always fit. No token rule ties
/// `radii.chip` to `tooltip.height`.
fn corner_radius(tokens: &Tokens) -> f32 {
    tokens
        .dark_frost
        .radius
        .min(tokens.meniscus().tooltip.height / 2.)
}

/// The card's size for `label`: it hugs its line, is never narrower than it
/// is tall, and is never wider than the token allows or than `widest` px.
fn card_size(label: &SharedString, tokens: &Tokens, widest: Option<f32>, cx: &App) -> Size<Pixels> {
    let tooltip = tokens.meniscus().tooltip;
    let run = TextRun {
        len: label.len(),
        font: materials::ui_font(cx),
        color: Default::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = WindowTextSystem::new(cx.text_system().clone())
        .shape_line(label.clone(), px(bar::BODY_SIZE), &[run], None)
        .width();
    let widest = widest.map_or(tooltip.max_width, |widest| tooltip.max_width.min(widest));
    let width = (f32::from(line).ceil() + 1. + 2. * tooltip.padding)
        .min(widest)
        .max(tooltip.height);
    size(px(width), px(tooltip.height))
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
impl Tooltips {
    /// The tooltip's surface, when one is shown.
    pub(in crate::ui) fn window(&self) -> Option<AnyWindowHandle> {
        self.window
    }
}

/// What a tooltip draws, for the scenario tests.
#[cfg(test)]
pub(in crate::ui) struct Drawn {
    pub label: String,

    /// The card on the tooltip's surface.
    pub card: Bounds<Pixels>,

    /// How far under its place the card starts, and its opacity there.
    pub first_offset: f32,
    pub first_opacity: f32,
    pub duration: Duration,
}

/// Read what the tooltip in `window` draws.
#[cfg(test)]
pub(in crate::ui) fn drawn(
    window: AnyWindowHandle,
    cx: &mut gpui_kit::TestAppContext,
) -> core::result::Result<Drawn, Box<dyn std::error::Error>> {
    let tooltip = window.downcast::<Tooltip>().ok_or("Should be a tooltip")?;
    Ok(tooltip.update(cx, |tooltip, _, cx| {
        let tokens = tooltip.shell.read(cx).tokens().clone();
        let entrance = Entrance::new(&tokens);
        let rise = px(entrance.rise);
        let first = entrance.pose(0.);
        Drawn {
            label: tooltip.label.to_string(),
            card: Bounds::new(gpui_kit::point(rise, rise), tooltip.card),
            first_offset: first.offset,
            first_opacity: first.opacity,
            duration: entrance.duration,
        }
    })?)
}

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::theme::{Meniscus, Preferences};

    fn anchor(center: f32, edge: f32, above: bool) -> Anchor {
        Anchor {
            display_id: DisplayId::new(1),
            output: size(px(1280.), px(720.)),
            center: px(center),
            edge: px(edge),
            above,
        }
    }

    #[test]
    fn test_app_bar_tooltip_anchor_surface_opens_under_the_bar_centred_on_its_trigger() -> Result<()>
    {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let card = size(px(60.), px(30.));

        // -- Exec
        let surface = anchor(640., 36., false).surface(card, &tokens);

        // -- Check
        // The card is 6 px under the bar, and the surface adds the 4 px rise
        // on each side.
        assert_eq!(
            surface,
            Bounds::new(
                gpui_kit::point(px(610. - 4.), px(42. - 4.)),
                size(px(68.), px(38.))
            )
        );

        Ok(())
    }

    #[test]
    fn test_app_bar_tooltip_anchor_surface_opens_over_the_dock_clear_of_it() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let card = size(px(60.), px(30.));
        // A dock 60 px tall, 12 px above the bottom of a 720 px output.
        let dock_top = 720. - 12. - 60.;

        // -- Exec
        let surface = anchor(640., dock_top, true).surface(card, &tokens);

        // -- Check
        // The card ends 6 px over the dock, and the room for the rise under
        // it stops short of the dock.
        assert_eq!(surface.origin.y + px(4.) + card.height, px(dock_top - 6.));
        assert!(surface.bottom() < px(dock_top));
        assert_eq!(surface.origin.x, px(610. - 4.));

        Ok(())
    }

    #[test]
    fn test_app_bar_tooltip_anchor_surface_stays_on_the_output_at_its_edges() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let card = size(px(120.), px(30.));

        // -- Exec
        let left = anchor(10., 36., false).surface(card, &tokens);
        let right = anchor(1275., 36., false).surface(card, &tokens);

        // -- Check
        assert_eq!(left.left(), px(0.));
        assert_eq!(right.right(), px(1280.));

        Ok(())
    }

    #[test]
    fn test_app_bar_tooltip_corner_radius_never_exceeds_half_the_height() -> Result<()> {
        // -- Setup & Fixtures
        let mut wide_corners = Meniscus::default();
        wide_corners.radii.chip = 16.;

        // -- Exec & Check
        // The built-in 8 px chip radius fits the 30 px tooltip.
        assert_eq!(corner_radius(&Tokens::default()), 8.);
        // A 16 px chip radius would need 32 px, so the tooltip is a pill.
        let tokens = Tokens::new(wide_corners, Preferences::default());
        assert_eq!(tokens.dark_frost.radius, 16.);
        assert_eq!(corner_radius(&tokens), 15.);

        Ok(())
    }

    #[test]
    fn test_app_bar_tooltip_entrance_pose_fades_in_while_it_rises() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let entrance = Entrance::new(&tokens);

        // -- Exec & Check
        // The design language's 90 ms fade with a 4 px rise.
        assert_eq!(entrance.duration, Duration::from_millis(90));
        assert_eq!(
            entrance.pose(0.),
            Pose {
                offset: 4.,
                opacity: 0.
            }
        );
        let halfway = entrance.pose(entrance.presence(Duration::from_millis(45)));
        assert!(0. < halfway.offset && halfway.offset < 4.);
        assert!(0. < halfway.opacity && halfway.opacity < 1.);
        assert_eq!(
            entrance.pose(entrance.presence(Duration::from_millis(200))),
            Pose {
                offset: 0.,
                opacity: 1.
            }
        );

        Ok(())
    }

    #[test]
    fn test_app_bar_tooltip_entrance_pose_reduced_motion_crossfades_in_place() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::new(
            Meniscus::default(),
            Preferences {
                reduced_motion: true,
                ..Preferences::default()
            },
        );
        let entrance = Entrance::new(&tokens);

        // -- Exec & Check
        assert_eq!(entrance.duration, Duration::from_millis(120));
        for presence in [0., 0.25, 1.] {
            assert_eq!(
                entrance.pose(presence),
                Pose {
                    offset: 0.,
                    opacity: presence
                }
            );
        }

        Ok(())
    }
}

// endregion: --- Tests
