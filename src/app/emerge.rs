//! Meniscus Emerge for frost panels.

use gpui_kit::{
    AnimationExt, AnyElement, AnyWindowHandle, Bounds, ClickEvent, Context, DisplayId, Div,
    IntoElement, PathBuilder, Pixels, Point, Render, Size, SpringAnimation, SpringConfig, Stateful,
    Window, WindowBounds, WindowKind, WindowOptions, canvas, div, layer_shell::Anchor, point,
    prelude::*, px, size,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use crate::services::popup_blur::{Mask as BlurMask, Placement as BlurPlacement, PopupBlur};
use crate::theme::{CubicBezier, MaterialType, Tokens, materials};

/// How long an emerge takes, from the motion tokens and the reduced-motion
/// preference.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    open: Duration,
    close: Duration,
    close_ease: CubicBezier,

    /// The crossfade that replaces the emerge under reduced motion.
    reduced: Option<Duration>,
}

impl Timing {
    pub(crate) fn new(tokens: &Tokens) -> Self {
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

pub(super) fn frost_surface(tokens: &Tokens, cx: &gpui_kit::App) -> Div {
    let (tint, ink, _) = materials::frost_palette(tokens);
    div()
        .size_full()
        .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
        .font_features(materials::tabular_numbers())
        .bg(tint)
        .text_color(ink)
        .text_size(px(13.))
        .rounded(px(materials::radius(MaterialType::Frost, tokens)))
        .border_1()
        .border_color(materials::bar_edge(tokens))
}

/// Use the laid-out control bounds for mouse and keyboard activation.
pub(crate) fn trigger<V: 'static>(
    control: Stateful<Div>,
    cx: &Context<V>,
    activate: impl Fn(&mut V, Bounds<Pixels>, &mut Window, &mut Context<V>) + 'static,
) -> Div {
    trigger_with(control, cx, activate, |control| control)
}

pub(crate) fn bar_trigger(
    id: &'static str,
    control: Stateful<Div>,
    open: bool,
    tokens: &Tokens,
    cx: &Context<super::ShellApp>,
    activate: impl Fn(&mut super::ShellApp, Bounds<Pixels>, &mut Window, &mut Context<super::ShellApp>)
    + 'static,
) -> Div {
    use crate::theme::ControlState;
    let (fill, edge, _) =
        materials::resolve_style(ControlState::Focused, MaterialType::Utility, tokens);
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
pub(crate) struct OverlayAnchor {
    button: Bounds<Pixels>,
    display_id: DisplayId,
    output: Size<Pixels>,
    output_uuid: Option<uuid::Uuid>,
}

impl OverlayAnchor {
    pub fn from_bar(
        button: Bounds<Pixels>,
        window: &Window,
        app: &gpui_kit::App,
        shell: &super::ShellApp,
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
        shell: &super::ShellApp,
    ) -> Option<Self> {
        let display = window.display(app)?;
        let output = shell.logical_display_size(&*display);
        Some(Self {
            button,
            display_id: display.id(),
            output,
            output_uuid: display.uuid().ok(),
        })
    }

    pub fn offset(mut self, offset: impl FnOnce(Size<Pixels>) -> Point<Pixels>) -> Self {
        self.button.origin += offset(self.output);
        self
    }

    pub(super) fn place(self, options: &mut WindowOptions) -> Emerge {
        let Some(bounds) = options.window_bounds else {
            return Emerge::new(None);
        };
        let desired = bounds.get_bounds().size;
        let popover = PopoverPlacement::new(self.button, self.output, desired);
        options.display_id = Some(self.display_id);
        popover.place(options);
        let mut motion = popover.motion();
        motion.blur_origin = self
            .output_uuid
            .map(|output| (output, popover.surface.origin));
        motion
    }
}

pub(super) trait EmergeView: Render {
    fn motion(&mut self) -> &mut Emerge;
}

/// Redirect an existing overlay without losing the trigger used to open it.
pub(super) fn retract<V: EmergeView + 'static>(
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

pub(super) struct Emerge {
    origin: Option<Point<Pixels>>,
    top_inset: Pixels,
    opens_up: bool,
    started: Rc<Cell<Option<Instant>>>,
    armed: bool,
    from: f32,
    target: f32,
    close_ready: bool,
    input_size: Option<(Size<Pixels>, Size<Pixels>)>,
    size_limit: Option<Size<Pixels>>,
    blur_origin: Option<(uuid::Uuid, Point<Pixels>)>,
    blur: Option<(BlurPlacement, PopupBlur, BlurMask)>,
}

/// Includes the transparent space that joins the button to the panel.
struct PopoverPlacement {
    surface: Bounds<Pixels>,
    origin: Point<Pixels>,
    top_inset: Pixels,
    opens_up: bool,
}

impl PopoverPlacement {
    fn new(button: Bounds<Pixels>, output: Size<Pixels>, desired: Size<Pixels>) -> Self {
        let center = button.center().x;
        let margin = if desired.width + px(24.) <= output.width {
            px(12.)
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
        let opens_up = below < desired.height + px(24.) && above > below;
        let edge = if opens_up {
            button.top()
        } else {
            button.bottom()
        };
        let top_inset = if opens_up {
            px(12.)
        } else {
            px(crate::top_bar::BAR_HEIGHT).max(edge) + px(12.) - edge
        };
        let available = if opens_up { above } else { below };
        let height = desired
            .height
            .min((available - top_inset - px(12.)).max(px(1.)));
        let surface_height = top_inset + height;
        let top = if opens_up {
            edge - surface_height
        } else {
            edge
        };
        Self {
            surface: Bounds::new(point(left, top), size(width, surface_height)),
            origin: point(center - left, px(0.)),
            top_inset,
            opens_up,
        }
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
            started: Rc::default(),
            armed: false,
            from: 0.,
            target: 1.,
            close_ready: false,
            input_size: None,
            size_limit: None,
            blur_origin: None,
            blur: None,
        }
    }

    pub fn settled() -> Self {
        Self {
            from: 1.,
            ..Self::new(None)
        }
    }

    pub fn centered(
        options: &mut WindowOptions,
        display: &dyn gpui_kit::PlatformDisplay,
        output: Size<Pixels>,
    ) -> Self {
        let Some(bounds) = options.window_bounds else {
            return Self::settled();
        };
        let desired = bounds.get_bounds().size;
        let panel = size(
            desired.width.min((output.width - px(24.)).max(px(1.))),
            desired.height.min((output.height - px(24.)).max(px(1.))),
        );
        let top_left = point(
            (output.width - panel.width) / 2.,
            (output.height - panel.height) / 2.,
        );
        PopoverPlacement {
            surface: Bounds::new(top_left, panel),
            origin: point(px(0.), px(0.)),
            top_inset: px(0.),
            opens_up: false,
        }
        .place(options);
        Self {
            size_limit: Some(panel),
            blur_origin: display.uuid().ok().map(|output| (output, top_left)),
            ..Self::settled()
        }
    }

    pub(super) fn without_blur(mut self) -> Self {
        self.blur_origin = None;
        self
    }

    pub fn anchored(&self) -> bool {
        self.top_inset > px(0.)
    }

    /// Whether the panel is retracting or has retracted.
    #[cfg(test)]
    pub fn retracting(&self) -> bool {
        self.target == 0.
    }

    pub fn local_origin(&self, point: Point<Pixels>) -> Point<Pixels> {
        point
            - gpui_kit::point(
                px(0.),
                if self.opens_up {
                    px(0.)
                } else {
                    self.top_inset
                },
            )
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
        self.close_ready = false;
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
        if self.target == 0. && !self.close_ready && self.progress(Instant::now(), timing) == 0. {
            self.close_ready = true;
            true
        } else {
            false
        }
    }

    pub fn finish_popup<V: 'static>(
        &mut self,
        shell: &gpui_kit::Entity<super::ShellApp>,
        window: &Window,
        tokens: &Tokens,
        cx: &mut Context<V>,
    ) {
        if self.take_finished_retraction(Timing::new(tokens)) {
            let handle = window.window_handle();
            let shell = shell.clone();
            cx.defer(move |cx| shell.update(cx, |shell, cx| shell.dismiss_popup(handle, cx)));
        }
    }

    pub fn panel(
        &mut self,
        window: &mut Window,
        tokens: &Tokens,
        content: impl IntoElement,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let size = self.panel_size(viewport);
        let progress = self.frame(window, Timing::new(tokens));
        let has_gutter = self.top_inset > px(0.);
        let content_top = if self.opens_up {
            px(0.)
        } else {
            self.top_inset
        };
        let content_bottom = if self.opens_up {
            self.top_inset
        } else {
            px(0.)
        };
        if self.size_limit.is_some() && self.input_size != Some((viewport, size)) {
            self.input_size = Some((viewport, size));
            // Hyprland configures a layer with the usable area when another
            // layer maps before this one's first commit arrives. Layer shell
            // lets a client take a smaller size than configured.
            if size != viewport {
                window.resize(size);
            }
            window.set_input_region(Some(&[Bounds::new(
                point(px(0.), content_top),
                gpui_kit::size(size.width, (size.height - self.top_inset).max(px(0.))),
            )]));
        }
        // The panel's own Wayland surface includes the motion gutter.
        // Only an unanchored panel can use GPUI's full-surface blur.
        let outline = self.frame_outline(size, tokens, progress);
        if has_gutter || self.blur_origin.is_some() {
            self.sync_blur(size, content_top, tokens, progress, outline.as_deref());
        } else if self.armed {
            if progress == 1. {
                materials::set_frost_backdrop(window, tokens);
            } else {
                window.set_background_appearance(gpui_kit::WindowBackgroundAppearance::Transparent);
            }
        }
        let content = div()
            .size_full()
            .pt(content_top)
            .pb(content_bottom)
            .child(content);
        div()
            .w(size.width)
            .h(size.height)
            .overflow_hidden()
            .child(self.draw(tokens, progress, outline, content))
            .into_any_element()
    }

    fn sync_blur(
        &mut self,
        size: Size<Pixels>,
        inset: Pixels,
        tokens: &Tokens,
        progress: f32,
        outline: Option<&[Point<Pixels>]>,
    ) {
        let Some((output, origin)) = self.blur_origin.filter(|_| {
            matches!(
                materials::glass_window_background(tokens),
                gpui_kit::WindowBackgroundAppearance::Blurred
            )
        }) else {
            self.blur = None;
            return;
        };
        let placement = BlurPlacement {
            output,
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
            self.blur = PopupBlur::start(placement)
                .ok()
                .map(|blur| (placement, blur, BlurMask::Empty));
        }
        let Some((_, blur, current)) = &mut self.blur else {
            return;
        };
        let mask = if let Some(outline) = outline {
            BlurMask::Outline(outline.to_vec())
        } else if progress > 0. {
            BlurMask::Rounded {
                top: f32::from(inset) as i32,
                height: f32::from(size.height - self.top_inset) as i32,
                radius: materials::radius(MaterialType::Frost, tokens) as i32,
            }
        } else {
            BlurMask::Empty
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

    pub fn content_size(&self, viewport: Size<Pixels>) -> Size<Pixels> {
        let panel = self.panel_size(viewport);
        size(panel.width, (panel.height - self.top_inset).max(px(0.)))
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

    fn draw(
        &self,
        tokens: &Tokens,
        progress: f32,
        outline: Option<Vec<Point<Pixels>>>,
        content: impl IntoElement,
    ) -> AnyElement {
        let Some(outline) = outline else {
            return div()
                .size_full()
                .opacity(progress)
                .child(content)
                .into_any_element();
        };
        let (base, _, _) = materials::frost_palette(tokens);
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .child(Self::paint_outline(outline, base))
            // Keep focused controls mounted so Escape still works mid-motion.
            .child(div().size_full().opacity(0.).child(content))
            .into_any_element()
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
    // An anchored surface ends at the button edge. Tuck the entire seed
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

    #[test]
    fn test_app_emerge_popover_placement_new_bar_keeps_button_anchor_at_edge() -> Result<()> {
        // -- Setup & Fixtures
        let output = size(px(1536.), px(864.));

        // -- Exec & Check
        for x in [px(44.), px(630.), px(1400.)] {
            let button = Bounds::new(point(x, px(4.)), size(px(32.), px(28.)));
            let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)));
            assert_eq!(
                popover.surface.origin + popover.origin,
                button.bottom_center()
            );
            assert_eq!(popover.surface.origin.y + popover.top_inset, px(48.));
            assert!(popover.surface.left() >= px(12.));
            assert!(popover.surface.right() <= output.width - px(12.));
        }

        Ok(())
    }

    #[test]
    fn test_app_emerge_popover_placement_new_dock_opens_above_button() -> Result<()> {
        // -- Setup & Fixtures
        let output = size(px(1536.), px(864.));
        let button = Bounds::new(point(px(780.), px(800.)), size(px(44.), px(44.)));

        // -- Exec
        let popover = PopoverPlacement::new(button, output, size(px(520.), px(440.)));

        // -- Check
        assert!(popover.opens_up);
        assert_eq!(popover.surface.bottom(), button.top());
        assert_eq!(popover.surface.left() + popover.origin.x, button.center().x);

        Ok(())
    }

    #[test]
    fn test_app_emerge_panel_size_configure_cannot_expand_past_placement() -> Result<()> {
        // -- Setup & Fixtures
        let display = size(px(1440.), px(900.));
        let button = Bounds::new(point(px(1020.), px(3.)), size(px(32.), px(28.)));
        let popover = PopoverPlacement::new(button, display, size(px(520.), px(440.)));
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
    fn test_app_emerge_neck_center_fits_seed_on_fractional_coordinate() -> Result<()> {
        // -- Exec & Check
        // These inputs inverted the original screen-coordinate clamp bounds.
        assert_eq!(neck_center(704., 677.5, 23.999_94, 12.), 689.5);

        Ok(())
    }

    #[test]
    fn test_app_emerge_seed_top_retracts_past_button_edge() -> Result<()> {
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
    fn test_app_emerge_outline_blur_region_covers_neck_and_leaves_gutter_clear() -> Result<()> {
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
    fn test_app_emerge_page_opacity_reduced_motion_fades_for_the_whole_duration() -> Result<()> {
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
    fn test_app_emerge_redirect_keeps_current_progress_when_reversed() -> Result<()> {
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
