//! Meniscus Emerge for frost panels.

use gpui_kit::{
    AnimationExt, AnyElement, AnyWindowHandle, Bounds, ClickEvent, Context, DisplayId, Div, Edges,
    IntoElement, PathBuilder, Pixels, Point, Render, Size, SpringAnimation, SpringConfig, Stateful,
    Window, WindowBounds, WindowKind, WindowOptions, canvas, div, layer_shell::Anchor, point,
    prelude::*, px, size,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use crate::services::display_socket::DisplaySocket;
use crate::services::popup_blur::{Mask as BlurMask, Placement as BlurPlacement, PopupBlur};
use crate::theme::materials::FrostDepth;
use crate::theme::{Card, CubicBezier, Margin, MaterialType, Pointer, Tokens, materials};

/// The gap between a panel and the edge of its output, and between a bar or
/// dock control and the panel that opens from it.
const GAP: Pixels = px(12.);

/// How long an emerge takes, from the motion tokens and the reduced-motion
/// preference.
#[derive(Clone, Copy)]
pub(in crate::ui) struct Timing {
    open: Duration,
    close: Duration,
    close_ease: CubicBezier,

    /// The crossfade that replaces the emerge under reduced motion.
    reduced: Option<Duration>,
}

impl Timing {
    pub(in crate::ui) fn new(tokens: &Tokens) -> Self {
        let motion = tokens.motion;
        Self {
            open: motion.popover.open,
            close: motion.popover.close,
            close_ease: motion.ease_in_out,
            reduced: tokens
                .preferences()
                .reduced_motion
                .then_some(motion.reduced),
        }
    }
}

/// The container of a frost panel's content, with frost's font and ink.
/// [`Emerge::panel`] draws the frost itself behind it.
pub(in crate::ui) fn frost_surface(tokens: &Tokens, cx: &gpui_kit::App) -> Div {
    let (_, ink, _) = materials::frost_palette(tokens);
    div()
        .size_full()
        .font(materials::ui_font(cx))
        .text_color(ink)
        .text_size(px(13.))
}

/// The room frost's shadow needs around a card. §2.3
fn shadow_room(tokens: &Tokens) -> Edges<Pixels> {
    let Margin {
        top,
        right,
        bottom,
        left,
    } = Margin::from_shadow(&tokens.meniscus().frost.shadow);
    Edges {
        top: px(top),
        right: px(right),
        bottom: px(bottom),
        left: px(left),
    }
}

/// Where a panel's blur surface goes: the display its worker connects to,
/// and the output on it. A shell without a display socket, such as a shell
/// built for a test, has nothing to blur.
fn blur_output(
    display: &dyn gpui_kit::PlatformDisplay,
    socket: Option<&DisplaySocket>,
) -> Option<(DisplaySocket, uuid::Uuid)> {
    socket.cloned().zip(display.uuid().ok())
}

/// Use the laid-out control bounds for mouse and keyboard activation.
pub(in crate::ui) fn trigger<V: 'static>(
    control: Stateful<Div>,
    cx: &Context<V>,
    activate: impl Fn(&mut V, Bounds<Pixels>, &mut Window, &mut Context<V>) + 'static,
) -> Div {
    trigger_with(control, cx, activate, |control| control)
}

pub(in crate::ui) fn bar_trigger(
    id: &'static str,
    control: Stateful<Div>,
    open: bool,
    tokens: &Tokens,
    cx: &Context<crate::ui::shell::ShellApp>,
    activate: impl Fn(
        &mut crate::ui::shell::ShellApp,
        Bounds<Pixels>,
        &mut Window,
        &mut Context<crate::ui::shell::ShellApp>,
    ) + 'static,
) -> Div {
    use crate::theme::ControlState;
    let (fill, edge, _) =
        materials::resolve_style(ControlState::Selected, MaterialType::Utility, tokens);
    let edge = edge.unwrap_or(fill);
    let reduced = tokens.preferences().reduced_motion;
    let spring = tokens.motion.popover.trigger_spring;
    let (rest_fill, rest_edge) = if tokens.preferences().high_contrast {
        let (fill, edge, _) =
            materials::resolve_style(ControlState::Resting, MaterialType::Utility, tokens);
        (fill, edge.unwrap_or(fill))
    } else {
        (
            gpui_kit::Rgba { a: 0., ..fill },
            gpui_kit::Rgba { a: 0., ..edge },
        )
    };
    let colors = move |control: Stateful<Div>, progress: f32| {
        let progress = progress.clamp(0.0, 1.0);
        control
            .bg(materials::blend_toward(rest_fill, fill, progress))
            .border_color(materials::blend_toward(rest_edge, edge, progress))
    };
    let target = if open { 1.0 } else { 0.0 };
    trigger_with(control, cx, activate, move |control| {
        if reduced {
            colors(control, target).into_any_element()
        } else {
            control
                .with_spring(
                    id,
                    SpringAnimation::new(SpringConfig::new(
                        spring.stiffness(),
                        spring.damping_coefficient(),
                        1.0,
                    ))
                    .to(target)
                    .from(0.0),
                    colors,
                )
                .into_any_element()
        }
    })
}

fn trigger_with<V: 'static, E: IntoElement>(
    control: Stateful<Div>,
    cx: &Context<V>,
    activate: impl Fn(&mut V, Bounds<Pixels>, &mut Window, &mut Context<V>) + 'static,
    decorate: impl FnOnce(Stateful<Div>) -> E,
) -> Div {
    let bounds = Rc::new(Cell::new(None));
    let click_bounds = bounds.clone();
    div()
        .flex_shrink_0()
        .on_children_prepainted(move |children, _, _| bounds.set(children.first().copied()))
        .child(decorate(control.on_click(cx.listener(
            move |view, _: &ClickEvent, window, cx| {
                if let Some(bounds) = click_bounds.get() {
                    activate(view, bounds, window, cx);
                }
            },
        ))))
}

/// Trigger bounds in logical pixels relative to a specific output.
pub(in crate::ui) struct OverlayAnchor {
    button: Bounds<Pixels>,
    display_id: DisplayId,
    output: Size<Pixels>,
    blur_output: Option<(DisplaySocket, uuid::Uuid)>,
}

impl OverlayAnchor {
    pub fn from_bar(
        button: Bounds<Pixels>,
        window: &Window,
        app: &gpui_kit::App,
        shell: &crate::ui::shell::ShellApp,
    ) -> Option<Self> {
        let mut anchor = Self::new(button, window, app, shell)?;
        // The full-width bar has already been configured in the layer's
        // coordinate space, even while the monitor snapshot is refreshing.
        anchor.output.width = window.viewport_size().width;
        Some(anchor)
    }

    pub fn new(
        button: Bounds<Pixels>,
        window: &Window,
        app: &gpui_kit::App,
        shell: &crate::ui::shell::ShellApp,
    ) -> Option<Self> {
        let display = window.display(app)?;
        let output = shell.logical_display_size(&*display);
        Some(Self {
            button,
            display_id: display.id(),
            output,
            blur_output: blur_output(&*display, shell.display_socket.as_ref()),
        })
    }

    pub fn offset(mut self, offset: impl FnOnce(Size<Pixels>) -> Point<Pixels>) -> Self {
        self.button.origin += offset(self.output);
        self
    }

    pub(in crate::ui) fn place(self, options: &mut WindowOptions, tokens: &Tokens) -> Emerge {
        let Some(bounds) = options.window_bounds else {
            return Emerge::new(None);
        };
        let desired = bounds.get_bounds().size;
        let popover = PopoverPlacement::new(self.button, self.output, desired, shadow_room(tokens));
        options.display_id = Some(self.display_id);
        popover.place(options);
        let mut motion = popover.motion();
        motion.blur_origin = self
            .blur_output
            .map(|(display, output)| (display, output, popover.surface.origin));
        motion
    }
}

pub(in crate::ui) trait EmergeView: Render {
    fn motion(&mut self) -> &mut Emerge;
}

/// Redirect an existing overlay without losing the trigger used to open it.
pub(in crate::ui) fn retract<V: EmergeView + 'static>(
    window: Option<AnyWindowHandle>,
    toggle: bool,
    timing: Timing,
    cx: &mut gpui_kit::App,
) -> bool {
    window
        .and_then(|window| window.downcast::<V>())
        .is_some_and(|window| {
            window
                .update(cx, |view, _, cx| {
                    if toggle {
                        view.motion().toggle_retraction(timing);
                    } else {
                        view.motion().retract(timing);
                    }
                    cx.notify();
                })
                .is_ok()
        })
}

pub(in crate::ui) struct Emerge {
    /// The control's centre on the edge the panel grows from, from the
    /// corner of the stage: the card and the gutter that joins it to the
    /// control.
    origin: Option<Point<Pixels>>,

    /// The gutter between the control's edge and the card.
    top_inset: Pixels,
    opens_up: bool,

    /// The space around the card on its surface: the room for its shadow,
    /// and the gutter on the control's side.
    margin: Edges<Pixels>,
    started: Rc<Cell<Option<Instant>>>,
    armed: bool,
    from: f32,
    target: f32,

    /// Set once the retraction has ended, until the panel is redirected. The
    /// task that removes the panel reads it.
    close_ready: Rc<Cell<bool>>,

    /// The viewport the input region was last set for, and that region.
    region: Option<(Size<Pixels>, Bounds<Pixels>)>,

    /// Set by a press that reaches the surface outside the card.
    pressed_outside: Rc<Cell<bool>>,
    size_limit: Option<Size<Pixels>>,

    /// The display and the output the blur surface goes on, and where the
    /// panel's surface sits on that output.
    blur_origin: Option<(DisplaySocket, uuid::Uuid, Point<Pixels>)>,
    blur: Option<(BlurPlacement, PopupBlur, BlurMask)>,
    depth: FrostDepth,
}

/// Where a frost card and the layer surface that carries it sit on their
/// output.
struct PopoverPlacement {
    card: Bounds<Pixels>,

    /// The card, the room for its shadow, and on the control's side the
    /// transparent gutter that joins the control to the card.
    surface: Bounds<Pixels>,
    origin: Point<Pixels>,
    top_inset: Pixels,
    opens_up: bool,
}

impl PopoverPlacement {
    fn new(
        button: Bounds<Pixels>,
        output: Size<Pixels>,
        desired: Size<Pixels>,
        shadow: Edges<Pixels>,
    ) -> Self {
        let center = button.center().x;
        let margin = if desired.width + GAP * 2. <= output.width {
            GAP
        } else {
            px(0.)
        };
        let width = if margin == px(0.) {
            output.width.max(px(1.))
        } else {
            desired.width
        };
        let left = (center - width / 2.).clamp(margin, (output.width - width - margin).max(margin));
        let below = output.height - button.bottom();
        let above = button.top();
        let opens_up = below < desired.height + GAP * 2. && above > below;
        let edge = if opens_up {
            button.top()
        } else {
            button.bottom()
        };
        let top_inset = if opens_up {
            GAP
        } else {
            px(crate::ui::bar::BAR_HEIGHT).max(edge) + GAP - edge
        };
        let available = if opens_up { above } else { below };
        let height = desired
            .height
            .min((available - top_inset - GAP).max(px(1.)));
        let top = if opens_up {
            edge - top_inset - height
        } else {
            edge + top_inset
        };
        let card = Bounds::new(point(left, top), size(width, height));
        // A card that opens downward ends its surface at the control's edge,
        // where the emerge's seed hides, so on that side the gutter is all
        // the room the shadow gets. A card that opens upward keeps the whole
        // room under it, over the dock, and the emerge is cut off at the
        // control's edge instead.
        let room = if opens_up {
            Edges {
                bottom: shadow.bottom.max(top_inset),
                ..shadow
            }
        } else {
            Edges {
                top: top_inset,
                ..shadow
            }
        };
        Self {
            card,
            surface: Self::surface(card, output, room),
            origin: point(center - left, px(0.)),
            top_inset,
            opens_up,
        }
    }

    /// A card with no control to grow from.
    fn unanchored(card: Bounds<Pixels>, output: Size<Pixels>, shadow: Edges<Pixels>) -> Self {
        Self {
            card,
            surface: Self::surface(card, output, shadow),
            origin: point(px(0.), px(0.)),
            top_inset: px(0.),
            opens_up: false,
        }
    }

    /// The surface that carries `card`: the card with `room` around it, as
    /// far as the output reaches.
    fn surface(card: Bounds<Pixels>, output: Size<Pixels>, room: Edges<Pixels>) -> Bounds<Pixels> {
        let within = |room: Pixels, space: Pixels| room.min(space).max(px(0.));
        Bounds::from_corners(
            point(
                card.left() - within(room.left, card.left()),
                card.top() - within(room.top, card.top()),
            ),
            point(
                card.right() + within(room.right, output.width - card.right()),
                card.bottom() + within(room.bottom, output.height - card.bottom()),
            ),
        )
    }

    fn place(&self, options: &mut WindowOptions) {
        options.window_bounds = Some(WindowBounds::Windowed(self.surface));
        let WindowKind::LayerShell(layer) = &mut options.kind else {
            return;
        };
        layer.anchor = Anchor::TOP | Anchor::LEFT;
        // The origin is relative to the output, including the bar's space.
        layer.exclusive_zone = Some(px(-1.));
        layer.margin = Some((self.surface.origin.y, px(0.), px(0.), self.surface.origin.x));
        options.window_background = gpui_kit::WindowBackgroundAppearance::Transparent;
    }

    fn motion(&self) -> Emerge {
        Emerge {
            top_inset: self.top_inset,
            opens_up: self.opens_up,
            margin: Edges {
                top: self.card.top() - self.surface.top(),
                right: self.surface.right() - self.card.right(),
                bottom: self.surface.bottom() - self.card.bottom(),
                left: self.card.left() - self.surface.left(),
            },
            size_limit: Some(self.surface.size),
            ..Emerge::new(Some(self.origin))
        }
    }
}

impl Emerge {
    pub fn new(origin: Option<Point<Pixels>>) -> Self {
        Self {
            origin,
            top_inset: px(0.),
            opens_up: false,
            margin: Edges::default(),
            started: Rc::default(),
            armed: false,
            from: 0.,
            target: 1.,
            close_ready: Rc::default(),
            region: None,
            pressed_outside: Rc::default(),
            size_limit: None,
            blur_origin: None,
            blur: None,
            depth: FrostDepth::default(),
        }
    }

    pub fn settled() -> Self {
        Self {
            from: 1.,
            ..Self::new(None)
        }
    }

    /// A panel in the middle of its output, at the size `options` asks for.
    /// Its blur surface connects to `display_socket`.
    pub fn centered(
        options: &mut WindowOptions,
        display: &dyn gpui_kit::PlatformDisplay,
        display_socket: Option<&DisplaySocket>,
        output: Size<Pixels>,
        tokens: &Tokens,
    ) -> Self {
        let Some(bounds) = options.window_bounds else {
            return Self::settled();
        };
        let desired = bounds.get_bounds().size;
        let panel = size(
            desired.width.min((output.width - GAP * 2.).max(px(1.))),
            desired.height.min((output.height - GAP * 2.).max(px(1.))),
        );
        let top_left = point(
            (output.width - panel.width) / 2.,
            (output.height - panel.height) / 2.,
        );
        Self::placed(
            options,
            display,
            display_socket,
            output,
            Bounds::new(top_left, panel),
            tokens,
        )
    }

    /// A panel whose card is at `card` on its output, on a layer surface
    /// that also has room for the card's shadow. It has no control to grow
    /// from, so it is shown settled. Its blur surface connects to
    /// `display_socket`.
    pub fn placed(
        options: &mut WindowOptions,
        display: &dyn gpui_kit::PlatformDisplay,
        display_socket: Option<&DisplaySocket>,
        output: Size<Pixels>,
        card: Bounds<Pixels>,
        tokens: &Tokens,
    ) -> Self {
        let placement = PopoverPlacement::unanchored(card, output, shadow_room(tokens));
        placement.place(options);
        Self {
            origin: None,
            from: 1.,
            blur_origin: blur_output(display, display_socket)
                .map(|(display, output)| (display, output, placement.surface.origin)),
            ..placement.motion()
        }
    }

    /// Grow into place from the panel's top edge instead of showing settled.
    pub(in crate::ui) fn with_opening(mut self) -> Self {
        self.from = 0.;
        self
    }

    pub(in crate::ui) fn without_blur(mut self) -> Self {
        self.blur_origin = None;
        self
    }

    /// The space around the card on its surface.
    pub fn margin(&self) -> Edges<Pixels> {
        self.margin
    }

    /// The region of the surface that takes input, once a frame has set it.
    #[cfg(test)]
    pub fn input_region(&self) -> Option<Bounds<Pixels>> {
        self.region.map(|(_, region)| region)
    }

    pub fn anchored(&self) -> bool {
        self.top_inset > px(0.)
    }

    /// Whether the panel is retracting or has retracted.
    #[cfg(test)]
    pub fn retracting(&self) -> bool {
        self.target == 0.
    }

    /// A point of the surface, from the card's corner.
    pub fn local_origin(&self, point: Point<Pixels>) -> Point<Pixels> {
        point - gpui_kit::point(self.margin.left, self.margin.top)
    }

    pub fn retract(&mut self, timing: Timing) {
        self.redirect(0., timing, Instant::now());
    }

    pub fn toggle_retraction(&mut self, timing: Timing) {
        self.redirect(1. - self.target, timing, Instant::now());
    }

    fn redirect(&mut self, target: f32, timing: Timing, now: Instant) {
        if self.target == target {
            return;
        }
        self.from = self.progress(now, timing);
        self.target = target;
        self.started.set(Some(now));
        self.close_ready.set(false);
    }

    fn progress(&self, now: Instant, timing: Timing) -> f32 {
        let Some(start) = self.started.get() else {
            return self.from;
        };
        let distance = (self.target - self.from).abs();
        let full = match timing.reduced {
            Some(crossfade) => crossfade,
            None if self.target > 0. => timing.open,
            None => timing.close,
        };
        let duration = full.mul_f32(distance).max(Duration::from_millis(1));
        let u = (now.duration_since(start).as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
        let u = if self.target == 0. && timing.reduced.is_none() {
            timing.close_ease.ease(u)
        } else {
            u
        };
        if u == 1. {
            self.target
        } else {
            lerp(self.from, self.target, u)
        }
    }

    pub fn take_finished_retraction(&mut self, timing: Timing) -> bool {
        if self.target == 0.
            && !self.close_ready.get()
            && self.progress(Instant::now(), timing) == 0.
        {
            self.close_ready.set(true);
            true
        } else {
            false
        }
    }

    pub fn finish_popup<V: 'static>(
        &mut self,
        shell: &gpui_kit::Entity<crate::ui::shell::ShellApp>,
        window: &Window,
        tokens: &Tokens,
        cx: &mut Context<V>,
    ) {
        let handle = window.window_handle();
        if self.take_finished_retraction(Timing::new(tokens)) {
            let shell = shell.clone();
            let close_ready = self.close_ready.clone();
            // GPUI updates the window once more after it has drawn this
            // frame, so a task removes the window once the frame is over. A
            // panel that was opened again by then stays.
            cx.spawn(async move |_, cx| {
                if close_ready.get() {
                    shell.update(cx, |shell, cx| shell.dismiss_popup(handle, cx));
                }
            })
            .detach();
        }
        // The compositor sends a press in the shadow's margin to whatever is
        // behind the surface, the popup backdrop. One that reaches the
        // surface all the same closes the popup the same way.
        if self.pressed_outside.take() {
            let shell = shell.clone();
            cx.defer(move |cx| shell.update(cx, |shell, cx| shell.retract_popup(handle, cx)));
        }
    }

    /// Draw the panel on its surface: the frost card with its shadow, rims,
    /// and nub, and `content` on the card. While the panel emerges, the card
    /// is the blob that grows from its control.
    pub fn panel(
        &mut self,
        window: &mut Window,
        tokens: &Tokens,
        content: impl IntoElement,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let surface = self.panel_size(viewport);
        let card = self.card(surface);
        let progress = self.frame(window, Timing::new(tokens));
        if self.size_limit.is_some() && self.region != Some((viewport, card)) {
            self.region = Some((viewport, card));
            // Hyprland configures a layer with the usable area when another
            // layer maps before this one's first commit arrives. Layer shell
            // lets a client take a smaller size than configured.
            if surface != viewport {
                window.resize(surface);
            }
            // The room for the shadow and the gutter take no input, so a
            // press there is a press outside the card.
            window.set_input_region(Some(&[card]));
        }
        let shape = self.shape(card, tokens);
        let stage = self.stage(card);
        let blob = self
            .frame_outline(stage.size, tokens, progress)
            .map(|outline| {
                let outline = outline.into_iter().map(|vertex| vertex + stage.origin);
                // The surface of a panel that opens upward reaches past its
                // control's edge, for the shadow. The blob ends at that
                // edge, which keeps its seed hidden.
                if self.opens_up {
                    clip_under(outline.collect(), stage.bottom())
                } else {
                    outline.collect()
                }
            });
        if self.size_limit.is_some() {
            // The compositor blurs only behind the frost: the blob while the
            // panel emerges, then the card and its nub.
            let mask = match &blob {
                Some(blob) => BlurMask::Outline(blob.clone()),
                None if progress > 0. => BlurMask::Outline(
                    shape
                        .outline()
                        .into_iter()
                        .map(|[x, y]| point(px(x), px(y)))
                        .collect(),
                ),
                None => BlurMask::Empty,
            };
            self.sync_blur(surface, tokens, mask);
        } else if self.armed {
            // A panel the shell could not place fills its surface, so GPUI's
            // full-surface blur fits it.
            if progress == 1. {
                materials::set_frost_backdrop(window, tokens);
            } else {
                window.set_background_appearance(gpui_kit::WindowBackgroundAppearance::Transparent);
            }
        }
        let depth = self.depth.element(shape, surface, tokens, window);
        // The content stays inside the inner rim, the card's outermost px.
        let content = div()
            .absolute()
            .left(card.left())
            .top(card.top())
            .w(card.size.width)
            .h(card.size.height)
            .p(px(1.))
            .occlude()
            .child(content);
        let pressed_outside = self.pressed_outside.clone();
        let body = match blob {
            Some(blob) => {
                let (base, _, _) = materials::frost_palette(tokens);
                div()
                    .child(Self::paint_outline(blob, base))
                    // Keep focused controls mounted so Escape still works mid-motion.
                    .child(content.opacity(0.))
            }
            None => div().opacity(progress).child(depth).child(content),
        };
        div()
            .w(surface.width)
            .h(surface.height)
            .overflow_hidden()
            .on_any_mouse_down(move |_, window, _| {
                pressed_outside.set(true);
                window.refresh();
            })
            .child(body.size_full().relative())
            .into_any_element()
    }

    /// The card on a surface of `surface` px.
    fn card(&self, surface: Size<Pixels>) -> Bounds<Pixels> {
        let Edges {
            top,
            right,
            bottom,
            left,
        } = self.margin;
        Bounds::new(
            point(left, top),
            size(
                (surface.width - left - right).max(px(0.)),
                (surface.height - top - bottom).max(px(0.)),
            ),
        )
    }

    /// The card and the gutter that joins it to its control: the area the
    /// emerge is drawn in.
    fn stage(&self, card: Bounds<Pixels>) -> Bounds<Pixels> {
        let top = if self.opens_up {
            card.top()
        } else {
            card.top() - self.top_inset
        };
        Bounds::new(
            point(card.left(), top),
            size(card.size.width, card.size.height + self.top_inset),
        )
    }

    /// The card's shape at rest. A panel that opened from a control on an
    /// edge carries the nub that points at it. §2.3
    pub(in crate::ui) fn shape(&self, card: Bounds<Pixels>, tokens: &Tokens) -> Card {
        let pointer = self.origin.filter(|_| self.anchored()).map(|origin| {
            Pointer::new(
                f32::from(origin.x),
                tokens.meniscus().frost.nub,
                self.opens_up,
            )
        });
        Card {
            left: f32::from(card.left()),
            top: f32::from(card.top()),
            width: f32::from(card.size.width),
            height: f32::from(card.size.height),
            radius: materials::radius(MaterialType::Frost, tokens),
            pointer,
        }
    }

    fn sync_blur(&mut self, size: Size<Pixels>, tokens: &Tokens, mask: BlurMask) {
        let Some((display, output, origin)) = self.blur_origin.as_ref().filter(|_| {
            matches!(
                materials::glass_window_background(tokens),
                gpui_kit::WindowBackgroundAppearance::Blurred
            )
        }) else {
            self.blur = None;
            return;
        };
        let placement = BlurPlacement {
            output: *output,
            x: f32::from(origin.x) as i32,
            y: f32::from(origin.y) as i32,
            width: f32::from(size.width) as i32,
            height: f32::from(size.height) as i32,
        };
        if placement.width <= 0 || placement.height <= 0 {
            return;
        }
        if self
            .blur
            .as_ref()
            .is_none_or(|(current, _, _)| *current != placement)
        {
            self.blur = PopupBlur::start(display.clone(), placement)
                .ok()
                .map(|blur| (placement, blur, BlurMask::Empty));
        }
        let Some((_, blur, current)) = &mut self.blur else {
            return;
        };
        if *current != mask {
            current.clone_from(&mask);
            blur.set_mask(mask);
        }
    }

    pub fn page(
        &mut self,
        window: &mut Window,
        tokens: &Tokens,
        size: Size<Pixels>,
        content: impl IntoElement,
    ) -> Div {
        let progress = self.frame(window, Timing::new(tokens));
        let outline = self.frame_outline(size, tokens, progress);
        let popover = tokens.motion.popover;
        let (mut tint, _, _) = materials::resolve_style(
            crate::theme::ControlState::Focused,
            MaterialType::Utility,
            tokens,
        );
        tint.a *= f32::from(popover.page_blob_opacity.percent()) / 100. * (1. - progress);
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .children(outline.map(|outline| Self::paint_outline(outline, tint)))
            .child(
                div()
                    .size_full()
                    .opacity(page_opacity(
                        progress,
                        popover.page_fade_end,
                        tokens.preferences().reduced_motion,
                    ))
                    .child(content),
            )
    }

    fn panel_size(&self, viewport: Size<Pixels>) -> Size<Pixels> {
        self.size_limit.map_or(viewport, |limit| {
            size(
                viewport.width.min(limit.width),
                viewport.height.min(limit.height),
            )
        })
    }

    /// The size of the card on a surface the compositor configured as
    /// `viewport`.
    pub fn content_size(&self, viewport: Size<Pixels>) -> Size<Pixels> {
        self.card(self.panel_size(viewport)).size
    }

    fn frame(&mut self, window: &mut Window, timing: Timing) -> f32 {
        if !self.armed && self.from != self.target {
            self.armed = true;
            let started = self.started.clone();
            window.on_next_frame(move |window, _| {
                if started.get().is_none() {
                    started.set(Some(Instant::now()));
                }
                window.refresh();
            });
        }
        let progress = self.progress(Instant::now(), timing);
        if progress != self.target {
            window.request_animation_frame();
        }
        progress
    }

    fn frame_outline(
        &self,
        size: Size<Pixels>,
        tokens: &Tokens,
        progress: f32,
    ) -> Option<Vec<Point<Pixels>>> {
        let from_bar = self.top_inset > px(0.);
        if progress == 1.
            || tokens.preferences().reduced_motion
            || size.width <= px(0.)
            || size.height <= self.top_inset
        {
            return None;
        }
        let wide = f32::from(size.width);
        let tall = f32::from(size.height);
        let panel_top = f32::from(self.top_inset);
        let seed = tokens.motion.popover.seed;
        let origin = self.origin.unwrap_or(point(size.width / 2., px(8.)));
        let (x, y) = if from_bar {
            (f32::from(origin.x), f32::from(origin.y))
        } else {
            (
                f32::from(origin.x).clamp(seed / 2., (wide - seed / 2.).max(seed / 2.)),
                f32::from(origin.y).clamp(4., tall.max(4.)),
            )
        };
        let expansion = phase(progress, 0.12, 1.);
        let growth = smooth(expansion);
        let width = lerp(seed.min(wide), wide, growth);
        let left = (lerp(x, wide / 2., growth) - width / 2.).clamp(0., (wide - width).max(0.));
        let seed_top = seed_top(y, seed, from_bar, progress);
        let top = lerp(seed_top, panel_top, growth).min(tall);
        let height = lerp(seed.min(tall), tall - panel_top, growth).min(tall - top);
        let radius = lerp(
            seed / 2.,
            materials::radius(MaterialType::Frost, tokens),
            growth,
        );
        let neck_strength =
            smooth(phase(top - y, 0., seed / 2.)) * (1. - smooth(phase(progress, 0.46, 0.80)));
        let neck = (!tokens.preferences().power_saver && neck_strength > 0.).then_some((
            x,
            y,
            neck_strength,
        ));

        let blob = Blob {
            left,
            top,
            width,
            height,
            radius,
        };
        Some(blob.outline(neck, |x, y| {
            point(px(x), px(if self.opens_up { tall - y } else { y }))
        }))
    }

    fn paint_outline(outline: Vec<Point<Pixels>>, fill: gpui_kit::Rgba) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let mut path = PathBuilder::fill();
                if let Some((first, rest)) = outline.split_first() {
                    path.move_to(bounds.origin + *first);
                    for vertex in rest {
                        path.line_to(bounds.origin + *vertex);
                    }
                    path.close();
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, fill);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

struct Blob {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    radius: f32,
}

impl Blob {
    /// The neck forms part of the top edge so the tint is drawn only once.
    fn outline(
        &self,
        neck: Option<(f32, f32, f32)>,
        at: impl Fn(f32, f32) -> Point<Pixels>,
    ) -> Vec<Point<Pixels>> {
        let Self {
            left,
            top,
            width,
            height,
            radius,
        } = *self;
        let right = left + width;
        let bottom = top + height;
        let shoulder = neck.map_or(0., |(_, _, pinch)| (width * 0.32).min(28.) * pinch);
        let radius = radius.min((width / 2. - shoulder).max(0.)).min(height / 2.);
        let tangent = 0.552_284_8 * radius;
        let mut path = Outline::new(at(left + radius, top));
        if let Some((x, y, pinch)) = neck {
            let center = neck_center(x, left, width, radius + shoulder);
            let stem = 6.5 * pinch;
            let rise = top - y;
            path.line_to(at(center - shoulder, top));
            path.cubic_bezier_to(
                at(x - stem, y),
                at(center - shoulder + shoulder * 0.7, top),
                at(x - stem, y + rise * 0.52),
            );
            path.line_to(at(x + stem, y));
            path.cubic_bezier_to(
                at(center + shoulder, top),
                at(x + stem, y + rise * 0.52),
                at(center + shoulder - shoulder * 0.7, top),
            );
        }
        path.line_to(at(right - radius, top));
        path.cubic_bezier_to(
            at(right, top + radius),
            at(right - radius + tangent, top),
            at(right, top + radius - tangent),
        );
        path.line_to(at(right, bottom - radius));
        path.cubic_bezier_to(
            at(right - radius, bottom),
            at(right, bottom - radius + tangent),
            at(right - radius + tangent, bottom),
        );
        path.line_to(at(left + radius, bottom));
        path.cubic_bezier_to(
            at(left, bottom - radius),
            at(left + radius - tangent, bottom),
            at(left, bottom - radius + tangent),
        );
        path.line_to(at(left, top + radius));
        path.cubic_bezier_to(
            at(left + radius, top),
            at(left, top + radius - tangent),
            at(left + radius - tangent, top),
        );
        path.points
    }
}
// Use one flattened outline for paint and for the compositor mask so the
// background follows the neck as well as the rounded body.
struct Outline {
    points: Vec<Point<Pixels>>,
    last: Point<Pixels>,
}

impl Outline {
    fn new(start: Point<Pixels>) -> Self {
        Self {
            points: vec![start],
            last: start,
        }
    }

    fn line_to(&mut self, point: Point<Pixels>) {
        self.points.push(point);
        self.last = point;
    }

    fn cubic_bezier_to(&mut self, end: Point<Pixels>, a: Point<Pixels>, b: Point<Pixels>) {
        let start = self.last;
        for step in 1..=12 {
            let t = step as f32 / 12.;
            let u = 1. - t;
            self.line_to(
                start * u.powi(3) + a * (3. * u * u * t) + b * (3. * u * t * t) + end * t.powi(3),
            );
        }
    }
}

/// The part of `outline` that is not under the horizontal line `edge`.
fn clip_under(outline: Vec<Point<Pixels>>, edge: Pixels) -> Vec<Point<Pixels>> {
    let Some(mut previous) = outline.last().copied() else {
        return outline;
    };
    let mut clipped = Vec::with_capacity(outline.len() + 2);
    for vertex in outline {
        let inside = vertex.y <= edge;
        if inside != (previous.y <= edge) {
            let crossing = (edge - previous.y) / (vertex.y - previous.y);
            clipped.push(point(previous.x + (vertex.x - previous.x) * crossing, edge));
        }
        if inside {
            clipped.push(vertex);
        }
        previous = vertex;
    }
    clipped
}

fn neck_center(x: f32, left: f32, width: f32, inset: f32) -> f32 {
    // Work in local coordinates to keep a zero-width interval valid at
    // fractional screen positions.
    let inset = inset.min(width / 2.);
    left + (x - left).clamp(inset, width - inset)
}

/// A page's content fades in until the emerge reaches `fade_end`. Reduced
/// motion replaces the emerge with a crossfade that lasts the whole reduced
/// duration.
fn page_opacity(progress: f32, fade_end: f32, reduced: bool) -> f32 {
    if reduced {
        progress
    } else {
        phase(progress, 0., fade_end)
    }
}

fn phase(progress: f32, start: f32, end: f32) -> f32 {
    ((progress - start) / (end - start)).clamp(0., 1.)
}

fn seed_top(anchor: f32, seed: f32, at_surface_edge: bool, progress: f32) -> f32 {
    // An anchored emerge ends at the button edge. Tuck the entire seed
    // behind that edge so retraction ends inside the button.
    let depth = if at_surface_edge { seed } else { seed / 2. };
    lerp(
        anchor - depth,
        anchor + 14.,
        smooth(phase(progress, 0., 0.22)),
    )
}

fn lerp(from: f32, to: f32, u: f32) -> f32 {
    from + (to - from) * u
}

fn smooth(u: f32) -> f32 {
    u * u * (3. - 2. * u)
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    /// The room the built-in frost shadow needs.
    fn room() -> Edges<Pixels> {
        shadow_room(&Tokens::default())
    }

    #[test]
    fn test_ui_emerge_popover_placement_new_bar_keeps_button_anchor_at_edge() -> Result<()> {
        // -- Setup & Fixtures
        let output = size(px(1536.), px(864.));

        // -- Exec & Check
        for x in [px(44.), px(630.), px(1400.)] {
            let button = Bounds::new(point(x, px(4.)), size(px(32.), px(28.)));
            let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)), room());
            assert_eq!(
                point(popover.card.left(), popover.surface.top()) + popover.origin,
                button.bottom_center()
            );
            assert_eq!(popover.surface.origin.y + popover.top_inset, px(48.));
            assert_eq!(popover.card.top(), px(48.));
            assert!(popover.card.left() >= px(12.));
            assert!(popover.card.right() <= output.width - px(12.));
        }

        Ok(())
    }

    #[test]
    fn test_ui_emerge_popover_placement_new_dock_opens_above_button() -> Result<()> {
        // -- Setup & Fixtures
        let output = size(px(1536.), px(864.));
        let button = Bounds::new(point(px(780.), px(800.)), size(px(44.), px(44.)));

        // -- Exec
        let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)), room());

        // -- Check
        assert!(popover.opens_up);
        assert_eq!(popover.card.bottom() + popover.top_inset, button.top());
        assert_eq!(popover.card.left() + popover.origin.x, button.center().x);

        Ok(())
    }

    #[test]
    fn test_ui_emerge_popover_placement_new_dock_keeps_the_whole_room_for_the_shadow_under_the_card()
    -> Result<()> {
        // -- Setup & Fixtures
        let output = size(px(1536.), px(864.));
        // The Apps tile of a dock 12 px over the bottom of the output, and
        // of a dock revealed at the bottom edge.
        let tiles = [px(800.), px(812.)];

        // -- Exec & Check
        for top in tiles {
            let button = Bounds::new(point(px(780.), top), size(px(44.), px(44.)));
            let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)), room());
            let motion = popover.motion();
            // The card ends 12 px over the tile. The surface goes on for the
            // 44 px of the shadow, over the dock, and has 20 px above and
            // 32 px at each side.
            assert_eq!(popover.card.bottom(), top - px(12.));
            assert_eq!(popover.surface.bottom(), popover.card.bottom() + px(44.));
            assert_eq!(
                motion.margin(),
                Edges {
                    top: px(20.),
                    right: px(32.),
                    bottom: px(44.),
                    left: px(32.),
                }
            );
            // The emerge is still drawn in the card and the 12 px gutter
            // that ends at the tile's edge.
            let card = motion.card(popover.surface.size);
            assert_eq!(card.size, popover.card.size);
            assert_eq!(motion.stage(card).bottom(), card.bottom() + px(12.));
        }
        // A tile at the bottom of the output leaves the shadow the 26 px the
        // output has under the card.
        let button = Bounds::new(point(px(780.), px(850.)), size(px(44.), px(14.)));
        let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)), room());
        assert_eq!(popover.surface.bottom(), output.height);

        Ok(())
    }

    #[test]
    fn test_ui_emerge_clip_under_cuts_the_outline_at_the_edge() -> Result<()> {
        // -- Setup & Fixtures
        // A square from 10 to 30, cut at 20.
        let square = vec![
            point(px(10.), px(10.)),
            point(px(30.), px(10.)),
            point(px(30.), px(30.)),
            point(px(10.), px(30.)),
        ];

        // -- Exec
        let clipped = clip_under(square.clone(), px(20.));

        // -- Check
        assert_eq!(
            clipped,
            vec![
                point(px(10.), px(20.)),
                point(px(10.), px(10.)),
                point(px(30.), px(10.)),
                point(px(30.), px(20.)),
            ]
        );
        // An outline over the edge stays whole, and one under it is gone.
        assert_eq!(clip_under(square.clone(), px(40.)), square);
        assert_eq!(clip_under(square, px(5.)), Vec::new());

        Ok(())
    }

    #[test]
    fn test_ui_emerge_panel_size_configure_cannot_expand_past_placement() -> Result<()> {
        // -- Setup & Fixtures
        let display = size(px(1440.), px(900.));
        let button = Bounds::new(point(px(1020.), px(3.)), size(px(32.), px(28.)));
        let popover = PopoverPlacement::new(button, display, size(px(520.), px(440.)), room());
        let motion = popover.motion();
        let large_configure = size(px(1440.), px(864.));

        // -- Exec & Check
        assert_eq!(motion.panel_size(large_configure), popover.surface.size);
        assert_eq!(
            motion.content_size(large_configure),
            size(px(520.), px(440.))
        );

        Ok(())
    }

    #[test]
    fn test_ui_emerge_popover_placement_new_surface_is_the_card_plus_room_for_its_shadow()
    -> Result<()> {
        // -- Setup & Fixtures
        let output = size(px(1536.), px(864.));
        let button = Bounds::new(point(px(630.), px(4.)), size(px(32.), px(28.)));

        // -- Exec
        let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)), room());
        let motion = popover.motion();

        // -- Check
        // 32 px at the sides and 44 px below. Above, the surface still ends
        // at the control's edge, 16 px over the card.
        assert_eq!(popover.card.size, size(px(520.), px(440.)));
        assert_eq!(
            popover.surface,
            Bounds::new(
                point(popover.card.left() - px(32.), px(32.)),
                size(px(584.), px(500.))
            )
        );
        assert_eq!(
            motion.card(popover.surface.size),
            Bounds::new(point(px(32.), px(16.)), popover.card.size)
        );
        // A point of the surface maps onto the card for a page's emerge.
        assert_eq!(
            motion.local_origin(point(px(32.), px(16.))),
            point(px(0.), px(0.))
        );

        Ok(())
    }

    #[test]
    fn test_ui_emerge_popover_placement_surface_stops_at_the_edge_of_the_output() -> Result<()> {
        // -- Setup & Fixtures
        let output = size(px(1536.), px(864.));
        // A card 12 px from the right edge and 30 px from the bottom.
        let card = Bounds::new(point(px(1004.), px(394.)), size(px(520.), px(440.)));

        // -- Exec
        let placement = PopoverPlacement::unanchored(card, output, room());

        // -- Check
        assert_eq!(placement.surface.right(), output.width);
        assert_eq!(placement.surface.bottom(), output.height);
        assert_eq!(placement.surface.left(), card.left() - px(32.));
        assert_eq!(placement.surface.top(), card.top() - px(20.));

        Ok(())
    }

    #[test]
    fn test_ui_emerge_shape_nub_points_at_the_control_only_when_anchored() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let output = size(px(1536.), px(864.));
        let button = Bounds::new(point(px(1400.), px(4.)), size(px(32.), px(28.)));
        let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)), room());
        let anchored = popover.motion();
        let unanchored = PopoverPlacement::unanchored(popover.card, output, room()).motion();

        // -- Exec
        let shape = anchored.shape(anchored.card(popover.surface.size), &tokens);
        let plain = unanchored.shape(unanchored.card(popover.surface.size), &tokens);

        // -- Check
        // The nub's tip is under the control's centre, in surface px.
        let tip = shape.nub_tip().ok_or("Should carry a nub")?;
        assert_eq!(
            px(tip) + popover.surface.left(),
            button.center().x,
            "the nub should sit under its control"
        );
        let nub = shape.pointer.ok_or("Should point at its control")?;
        assert_eq!((nub.width, nub.height, nub.below), (22., 9., false));
        assert_eq!(plain.pointer, None);

        Ok(())
    }

    #[test]
    fn test_ui_emerge_neck_center_fits_seed_on_fractional_coordinate() -> Result<()> {
        // -- Exec & Check
        // These inputs inverted the original screen-coordinate clamp bounds.
        assert_eq!(neck_center(704., 677.5, 23.999_94, 12.), 689.5);

        Ok(())
    }

    #[test]
    fn test_ui_emerge_seed_top_retracts_past_button_edge() -> Result<()> {
        // -- Setup & Fixtures
        let seed = Tokens::default().motion.popover.seed;

        // -- Exec & Check
        // Both opening directions use these coordinates before mirroring.
        assert_eq!(seed_top(0., seed, true, 0.) + seed, 0.);
        assert!(seed_top(0., seed, true, 0.07) + seed > 0.);
        assert_eq!(seed_top(0., seed, true, 0.22), 14.);
        assert_eq!(seed_top(32., seed, false, 0.) + seed / 2., 32.);

        Ok(())
    }

    #[test]
    fn test_ui_emerge_outline_blur_region_covers_neck_and_leaves_gutter_clear() -> Result<()> {
        // -- Setup & Fixtures
        let blob = Blob {
            left: 12.,
            top: 20.,
            width: 76.,
            height: 48.,
            radius: 12.,
        };

        // -- Exec
        let outline = blob.outline(Some((50., 0., 1.)), |x, y| point(px(x), px(y)));
        let mask = crate::services::popup_blur::mask_rectangles(&outline, 100, 80);

        // -- Check
        let covers = |x, y| {
            mask.iter().any(|&(left, top, width, height)| {
                x >= left && y >= top && x < left + width && y < top + height
            })
        };
        assert!(covers(50, 5));
        assert!(covers(50, 35));
        assert!(!covers(28, 5));
        assert!(!covers(12, 20));

        Ok(())
    }

    #[test]
    fn test_ui_emerge_shape_blur_region_is_the_card_and_its_nub_without_the_margin() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let output = size(px(1536.), px(864.));
        let button = Bounds::new(point(px(630.), px(4.)), size(px(32.), px(28.)));
        let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)), room());
        let motion = popover.motion();
        let card = motion.card(popover.surface.size);

        // -- Exec
        let outline: Vec<_> = motion
            .shape(card, &tokens)
            .outline()
            .into_iter()
            .map(|[x, y]| point(px(x), px(y)))
            .collect();
        let mask = crate::services::popup_blur::mask_rectangles(&outline, 584, 500);

        // -- Check
        let covers = |x, y| {
            mask.iter().any(|&(left, top, width, height)| {
                x >= left && y >= top && x < left + width && y < top + height
            })
        };
        // The card is at 32, 16 and is 520 by 440. Its middle is blurred, and
        // so is the nub over its top edge, under the control's centre.
        assert!(covers(292, 236));
        assert!(covers(292, 10));
        // Its rounded corners, the gutter beside the nub, and the room for
        // the shadow are not.
        assert!(!covers(33, 17));
        assert!(!covers(550, 454));
        assert!(!covers(200, 10));
        assert!(!covers(16, 236));
        assert!(!covers(292, 470));

        Ok(())
    }

    #[test]
    fn test_ui_emerge_page_opacity_reduced_motion_fades_for_the_whole_duration() -> Result<()> {
        // -- Setup & Fixtures
        let fade_end = Tokens::default().motion.popover.page_fade_end;

        // -- Exec & Check
        assert_eq!(page_opacity(0.5, fade_end, true), 0.5);
        assert!(page_opacity(0.9, fade_end, true) < 1.);
        assert_eq!(page_opacity(1., fade_end, true), 1.);
        assert_eq!(page_opacity(fade_end, fade_end, false), 1.);
        assert!(page_opacity(fade_end / 2., fade_end, false) < 1.);

        Ok(())
    }

    #[test]
    fn test_ui_emerge_redirect_keeps_current_progress_when_reversed() -> Result<()> {
        // -- Setup & Fixtures
        let mut motion = Emerge::new(None);
        let timing = Timing::new(&Tokens::default());
        let start = Instant::now();
        motion.started.set(Some(start));

        // -- Exec & Check
        let close_at = start + Duration::from_millis(100);
        let opening = motion.progress(close_at, timing);
        motion.redirect(0., timing, close_at);
        assert_eq!(motion.progress(close_at, timing), opening);
        let reopen_at = close_at + Duration::from_millis(20);
        let closing = motion.progress(reopen_at, timing);
        motion.redirect(1., timing, reopen_at);
        assert_eq!(motion.progress(reopen_at, timing), closing);

        Ok(())
    }
}

// endregion: --- Tests
