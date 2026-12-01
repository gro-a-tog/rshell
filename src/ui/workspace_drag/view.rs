//! Input-transparent workspace thumbnails shown during a compositor drag.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, Bounds, Context, Entity, IntoElement, Render, RenderImage, Subscription,
    Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, div, img, layer_shell,
    prelude::*, px, size,
};
use log::warn;

use crate::capture::{CaptureController, CaptureOptions, CaptureStatus, frame_to_thumbnail};
use crate::domain::{WindowId, WorkspaceId};
use crate::services::hyprland::{self, WorkspaceRectangle};
use crate::theme::{CubicBezier, DragMotion, Tokens, materials};
use crate::ui::osd::mishap;
use crate::ui::shell::{DeferredWindowRequest, ShellApp, defer_window_open};

/// The layer-shell namespace of the workspace drag pane.
const NAMESPACE: &str = "rshell-workspace-drag";
const PANE_HEIGHT_RATIO: f32 = 0.20;
const CARD_ASPECT_RATIO: f32 = 1.6;
const GAP: f32 = 10.;
const PADDING: f32 = 12.;
const MAX_CAPTURES: usize = 12;
pub(in crate::ui) const DEFAULT_ELASTICITY: u8 = 50;

fn shrink_progress(elapsed: f32, elasticity: u8, drag: &DragMotion) -> f32 {
    if elapsed >= drag.settle.as_secs_f32() {
        return 1.;
    }
    let damping_ratio = 1. - (f32::from(elasticity) / 100.) * 0.6;
    let spring = drag.spring;
    gpui_kit::SpringConfig::new(
        spring.stiffness(),
        spring.damping_coefficient() * damping_ratio,
        1.,
    )
    .step(
        gpui_kit::SpringState {
            position: 0.,
            velocity: 0.,
        },
        1.,
        elapsed,
    )
    .position
}

#[derive(Default)]
pub(in crate::ui) struct WorkspaceDrag {
    generation: u64,
    pending: Option<DeferredWindowRequest>,
    window: Option<AnyWindowHandle>,
    rectangles: Vec<WorkspaceRectangle>,
    images: HashMap<String, Arc<RenderImage>>,
    address: Option<String>,
    origin: Option<[f32; 2]>,
    pointer: Option<[f32; 2]>,
    pane_size: [f32; 2],
    requested_shrink: bool,
    shrink_started: Option<Instant>,
    slide: Option<Slide>,
    cards: Vec<(WorkspaceId, Bounds<gpui_kit::Pixels>)>,
}

/// What one pointer sample asks the command worker to do with the dragged
/// window.
#[derive(Debug, PartialEq)]
enum WindowRequest {
    /// Ask the patched compositor to scale the window down.
    Preview { address: String },

    /// Resize the window to `progress` along the shrink spring that began at
    /// `started`. A settled shrink is the last one until the pointer leaves.
    Shrink {
        address: String,
        started: Instant,
        progress: f32,
        settled: bool,
    },

    /// Undo the preview or the shrink.
    Restore,
}

impl WorkspaceDrag {
    pub(in crate::ui) fn window(&self) -> Option<AnyWindowHandle> {
        self.window
    }

    /// Stand in for the pane window that `show_workspace_drag` opens, which
    /// needs a compositor output.
    #[cfg(test)]
    pub(in crate::ui) fn set_window(&mut self, window: AnyWindowHandle) {
        self.window = Some(window);
    }

    pub(in crate::ui) fn accepts(&self, generation: u64) -> bool {
        generation == self.generation && (self.pending.is_some() || self.window.is_some())
    }
}

impl ShellApp {
    pub(in crate::ui) fn show_workspace_drag(
        &mut self,
        session: u64,
        address: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_drag.accepts(self.workspace_drag.generation) {
            return;
        }
        let Some(target) = self.bar_target.as_ref() else {
            return;
        };
        let Some(display) = cx
            .displays()
            .into_iter()
            .find(|display| display.id() == target.display_id)
        else {
            return;
        };
        let dimensions = self.logical_display_size(display.as_ref());
        let width = target.logical_width;
        let height = f32::from(dimensions.height) * PANE_HEIGHT_RATIO;
        if self.state().workspace_count() == 0 || width <= 2. * PADDING || height <= 2. * PADDING {
            return;
        }
        let cards = card_layout(
            width,
            height,
            self.state()
                .workspaces()
                .map(|workspace| workspace.id())
                .collect(),
        );
        let origin = self
            .output_router
            .outputs()
            .find(|route| target.monitor_name.as_deref() == Some(route.name()))
            .and_then(|route| route.origin());
        let display_id = target.display_id;
        let refresh_interval = display
            .refresh_interval()
            .filter(|interval| !interval.is_zero())
            .unwrap_or(Duration::from_secs_f64(1. / 60.));
        self.workspace_drag.address = address;
        let slide = Slide::new(&self.tokens.motion.drag, self.tokens.motion.ease_out);
        self.workspace_drag.slide = (!self.tokens.preferences().reduced_motion).then_some(slide);
        self.workspace_drag.pane_size = [width, height];
        self.workspace_drag.origin = origin;
        self.workspace_drag.cards = cards;
        let request = DeferredWindowRequest::default();
        self.workspace_drag.generation = self.workspace_drag.generation.wrapping_add(1);
        let generation = self.workspace_drag.generation;
        self.workspace_drag.pending = Some(request.clone());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(0.), px(0.)),
                size(px(width), px(height)),
            ))),
            display_id: Some(display_id),
            titlebar: None,
            focus: false,
            window_background: WindowBackgroundAppearance::Transparent,
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Overlay,
                anchor: layer_shell::Anchor::TOP,
                exclusive_zone: Some(px(-1.)),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };

        let shell = cx.entity();
        defer_window_open(
            cx,
            request,
            "workspace drag",
            options,
            move |window, cx| {
                window.set_input_region(Some(&[]));
                cx.new(|cx| DragStrip {
                    _subscription: cx.observe(&shell, |_, _, cx| cx.notify()),
                    shell,
                    width,
                    height,
                    slide,
                })
            },
            |shell, handle| {
                shell.workspace_drag.pending = None;
                shell.workspace_drag.window = Some(handle);
            },
            |shell| shell.workspace_drag.pending = None,
        );
        if let Err(error) = self.session.refresh_drag_layout(session, generation) {
            warn!(
                "could not ask where the windows are for workspace drag {generation}, so its cards stay empty: {error}"
            );
        }
        if let Some(paths) = hyprland::SocketPaths::from_env() {
            cx.spawn(async move |shell, cx| {
                let probe = paths.clone();
                let native_preview = cx
                    .background_executor()
                    .spawn(async move { hyprland::supports_native_drag_preview(&probe) })
                    .await
                    .unwrap_or_else(|error| {
                        warn!("could not probe for the native drag preview: {error}");
                        false
                    });
                let mut cursor_failed = false;
                loop {
                    let sampled_at = Instant::now();
                    let paths = paths.clone();
                    let pointer = cx
                        .background_executor()
                        .spawn(async move { hyprland::cursor_position(&paths) })
                        .await;
                    let active = shell.update(cx, |shell, cx| {
                        if !shell.workspace_drag.accepts(generation) {
                            return false;
                        }
                        // Keep the last state after a failed read and try again
                        // on the next frame. Report the failure once per drag.
                        let global_pointer = match pointer {
                            Ok(point) => point,
                            Err(error) => {
                                if !cursor_failed {
                                    cursor_failed = true;
                                    warn!(
                                        "could not read the cursor during a window drag: {error}"
                                    );
                                }
                                return true;
                            }
                        };
                        let pointer = shell.workspace_drag.local_point(Some(global_pointer));
                        let reduced_motion = shell.tokens.preferences().reduced_motion;
                        let motion = shell.tokens.motion.drag;
                        let elasticity = shell.drag_elasticity;
                        let drag = &mut shell.workspace_drag;
                        if let Some(request) = drag.window_request(
                            pointer,
                            native_preview,
                            &motion,
                            reduced_motion,
                            elasticity,
                            Instant::now(),
                        ) {
                            let queued = match &request {
                                WindowRequest::Preview { address } => {
                                    shell.session.preview_drag_window(
                                        session,
                                        generation,
                                        address,
                                        elasticity,
                                        reduced_motion,
                                    )
                                }
                                WindowRequest::Shrink {
                                    address, progress, ..
                                } => shell.session.set_drag_shrunk(
                                    session,
                                    generation,
                                    address,
                                    global_pointer,
                                    *progress,
                                ),
                                WindowRequest::Restore => shell
                                    .session
                                    .try_restore_drag_window(generation, Some(global_pointer)),
                            };
                            // A full queue drops the request. The next sample
                            // asks again.
                            if queued.is_ok() {
                                drag.record_queued(&request);
                            }
                        }
                        let previous = std::mem::replace(&mut drag.pointer, pointer);
                        if previous.and_then(|point| drag.hit(point))
                            != pointer.and_then(|point| drag.hit(point))
                        {
                            cx.notify();
                        }
                        true
                    });
                    if !matches!(active, Ok(true)) {
                        break;
                    }
                    cx.background_executor()
                        .timer(refresh_interval.saturating_sub(sampled_at.elapsed()))
                        .await;
                }
            })
            .detach();
        }
    }

    pub(in crate::ui) fn close_workspace_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.workspace_drag.pending.take() {
            pending.cancel();
        }
        if let Some(handle) = self.workspace_drag.window.take() {
            self.remove_popup(handle, cx);
        }
        if self.workspace_drag.requested_shrink {
            let generation = self.workspace_drag.generation;
            if self.session.try_restore_drag_window(generation, None)
                == Err(crate::services::session::CommandQueueError::Full)
            {
                cx.background_executor()
                    .spawn(self.session.restore_drag_window(generation))
                    .detach();
            }
            self.workspace_drag.requested_shrink = false;
        }
        self.workspace_drag.shrink_started = None;
        self.workspace_drag.rectangles.clear();
        self.workspace_drag.cards.clear();
        self.workspace_drag.address = None;
        self.workspace_drag.pointer = None;
        for (_, image) in self.workspace_drag.images.drain() {
            cx.drop_image(image, None);
        }
        cx.notify();
    }

    pub(in crate::ui) fn finish_workspace_drag(
        &mut self,
        session: u64,
        position: Option<[f32; 2]>,
        cx: &mut Context<Self>,
    ) {
        let drag = &self.workspace_drag;
        if drag.window.is_some()
            && let Some(address) = drag.address.clone()
            && let Some(point) = drag.local_point(position)
            && let Some(workspace) = drag.hit(point)
            && self.state().has_workspace(workspace)
            && self
                .state()
                .window(&WindowId::new(address.clone()))
                .is_some_and(|window| window.workspace() != Some(workspace))
            && let Err(error) = self.session.drop_window(session, address, workspace)
        {
            self.osd.fail(
                mishap::Mishap::MoveWindow,
                crate::Error::custom_from_err(error),
                &mut self.failure_history,
            );
        }
        self.close_workspace_drag(cx);
    }

    pub(in crate::ui) fn update_drag_rectangles(
        &mut self,
        rectangles: Vec<WorkspaceRectangle>,
        cx: &mut Context<Self>,
    ) {
        let generation = self.workspace_drag.generation;
        self.workspace_drag.set_rectangles(rectangles);
        let addresses = self.workspace_drag.capture_addresses();
        let display = self.display_socket.clone();
        cx.notify();
        // Each capture worker stops after the first frame, and all workers
        // stop when the drag ends.
        cx.spawn(async move |shell, cx| {
            let mut missing = MissingMiniatures::default();
            let mut pending = Vec::new();
            for address in addresses {
                let Some(window) = address
                    .strip_prefix("0x")
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok())
                else {
                    missing.add(
                        &address,
                        crate::Error::custom("its address is not a hexadecimal number"),
                    );
                    continue;
                };
                let options = CaptureOptions {
                    target_address: Some(window),
                    ..Default::default()
                };
                match CaptureController::start(options, display.clone()) {
                    Ok((controller, frames, statuses)) => {
                        pending.push((address, controller, frames, statuses));
                    }
                    Err(error) => missing.add(&address, error),
                }
            }
            let deadline = Instant::now() + CAPTURE_WAIT;
            while !pending.is_empty() && Instant::now() < deadline {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                let mut ready = Vec::new();
                pending.retain(|(address, _, frames, statuses)| {
                    if let Ok(frame) = frames.try_recv() {
                        ready.push((address.clone(), frame));
                        return false;
                    }
                    match statuses.try_iter().find_map(capture_failure) {
                        Some(reason) => {
                            missing.add(address, reason);
                            false
                        }
                        None => true,
                    }
                });
                let thumbnails = if ready.is_empty() {
                    Vec::new()
                } else {
                    cx.background_executor()
                        .spawn(async move {
                            ready
                                .into_iter()
                                .map(|(address, frame)| (frame_to_thumbnail(&frame), address))
                                .collect::<Vec<_>>()
                        })
                        .await
                };
                let mut images = Vec::new();
                for (thumbnail, address) in thumbnails {
                    match thumbnail {
                        Ok(image) => images.push((address, image)),
                        Err(error) => missing.add(&address, error),
                    }
                }
                let result = shell.update(cx, |shell, cx| {
                    if !shell.workspace_drag.accepts(generation) {
                        return false;
                    }
                    if !images.is_empty() {
                        shell.workspace_drag.images.extend(images);
                        cx.notify();
                    }
                    true
                });
                if !matches!(result, Ok(true)) {
                    break;
                }
            }
            // A drag that ends sooner leaves captures behind that did not fail.
            if Instant::now() >= deadline {
                for (address, ..) in &pending {
                    missing.add(
                        address,
                        crate::Error::custom("the compositor sent no frame in time"),
                    );
                }
            }
            missing.report();
        })
        .detach();
    }
}

/// How long a drag waits for the first frame of each window.
const CAPTURE_WAIT: Duration = Duration::from_secs(3);

/// The windows whose miniature one drag could not draw.
///
/// A drag captures up to [`MAX_CAPTURES`] windows over many frames, so the
/// failures are counted and logged in one warning when the captures end.
#[derive(Default)]
struct MissingMiniatures {
    count: usize,

    /// The first window without a miniature, and why it has none.
    first: Option<(String, crate::Failure)>,
}

impl MissingMiniatures {
    /// Count the window `address`, which has no miniature for `reason`.
    fn add(&mut self, address: &str, reason: impl Into<crate::Failure>) {
        self.count += 1;
        if self.first.is_none() {
            self.first = Some((address.to_owned(), reason.into()));
        }
    }

    /// Log one warning for all the windows counted, if any was.
    fn report(&self) {
        if let Some((address, reason)) = &self.first {
            warn!(
                "the workspace drag shows {} windows without a miniature, the first of them {address}: {reason}",
                self.count
            );
        }
    }
}

/// Why a capture ended without a frame, when `status` says that it did.
fn capture_failure(status: CaptureStatus) -> Option<crate::Failure> {
    match status {
        CaptureStatus::Unavailable { reason } | CaptureStatus::Error(reason) => Some(reason),
        CaptureStatus::SourceClosed => Some(crate::Error::custom("the window closed").into()),
        _ => None,
    }
}

impl WorkspaceDrag {
    /// Keep `rectangles` for the miniatures, without the dragged window. The
    /// compositor draws that window itself while it follows the pointer.
    fn set_rectangles(&mut self, mut rectangles: Vec<WorkspaceRectangle>) {
        rectangles.retain(|rect| Some(&rect.address) != self.address.as_ref());
        self.rectangles = rectangles;
    }

    /// The windows to capture for the miniatures, at most `MAX_CAPTURES`, so
    /// the number of compositor capture sessions stays bounded.
    fn capture_addresses(&self) -> Vec<String> {
        let mut addresses = Vec::new();
        for rect in &self.rectangles {
            if addresses.len() == MAX_CAPTURES {
                break;
            }
            if !addresses.contains(&rect.address) {
                addresses.push(rect.address.clone());
            }
        }
        addresses
    }

    fn local_point(&self, point: Option<[f32; 2]>) -> Option<[f32; 2]> {
        let [x, y] = point?;
        let [left, top] = self.origin?;
        Some([x - left, y - top])
    }

    /// The request for the dragged window with the pointer at `pointer`, in
    /// pane coordinates, or `None` when the window already has it.
    ///
    /// Entering the pane previews or shrinks the window, and leaving it
    /// restores the window. The patched compositor runs the preview spring
    /// itself. Otherwise each sample resizes the window until the spring
    /// settles, along `motion`'s spring and within its settle time.
    fn window_request(
        &self,
        pointer: Option<[f32; 2]>,
        native_preview: bool,
        motion: &DragMotion,
        reduced_motion: bool,
        elasticity: u8,
        now: Instant,
    ) -> Option<WindowRequest> {
        let inside = pointer.is_some_and(|[x, y]| {
            (0. ..self.pane_size[0]).contains(&x) && (0. ..self.pane_size[1]).contains(&y)
        });
        let Some(address) = self.address.as_ref().filter(|_| inside) else {
            return self.requested_shrink.then_some(WindowRequest::Restore);
        };
        if native_preview {
            return (!self.requested_shrink).then(|| WindowRequest::Preview {
                address: address.clone(),
            });
        }
        if self.requested_shrink && self.shrink_started.is_none() {
            return None;
        }
        let started = self.shrink_started.unwrap_or(now);
        let elapsed = now.saturating_duration_since(started).as_secs_f32();
        let settled = reduced_motion || elapsed >= motion.settle.as_secs_f32();
        let progress = if settled {
            1.
        } else {
            shrink_progress(elapsed, elasticity, motion)
        };
        Some(WindowRequest::Shrink {
            address: address.clone(),
            started,
            progress,
            settled,
        })
    }

    /// Record that the command worker accepted `request`.
    fn record_queued(&mut self, request: &WindowRequest) {
        match request {
            WindowRequest::Preview { .. } => self.requested_shrink = true,
            WindowRequest::Shrink {
                started, settled, ..
            } => {
                self.requested_shrink = true;
                self.shrink_started = (!*settled).then_some(*started);
            }
            WindowRequest::Restore => {
                self.requested_shrink = false;
                self.shrink_started = None;
            }
        }
    }

    fn hit(&self, [x, y]: [f32; 2]) -> Option<WorkspaceId> {
        if !(0. ..self.pane_size[1]).contains(&y) {
            return None;
        }
        let offset = self.slide.map_or(0., |slide| {
            slide.offset(self.pane_size[1], slide.progress())
        });
        self.cards
            .iter()
            .find(|(_, card)| card.contains(&gpui_kit::point(px(x), px(y - offset))))
            .map(|(id, _)| *id)
    }
}

/// The strip sliding down from the bar.
#[derive(Clone, Copy)]
struct Slide {
    started: Instant,
    duration: Duration,
    ease: CubicBezier,
}

impl Slide {
    fn new(drag: &DragMotion, ease: CubicBezier) -> Self {
        Self {
            started: Instant::now(),
            duration: drag.slide,
            ease,
        }
    }

    fn progress(&self) -> f32 {
        (self.started.elapsed().as_secs_f32() / self.duration.as_secs_f32()).min(1.)
    }

    /// The strip's vertical offset: a full height above at 0, in place at 1.
    fn offset(&self, height: f32, progress: f32) -> f32 {
        -height * (1. - self.ease.ease(progress))
    }
}

/// The pane's fill: see-through frost, thin enough to show the dragged
/// window the compositor draws below it, or solid frost when the preferences
/// ask for solid surfaces.
fn pane_fill(tokens: &Tokens) -> gpui_kit::Rgba {
    materials::to_rgba(tokens.see_through)
}

fn card_layout(
    width: f32,
    height: f32,
    ids: Vec<WorkspaceId>,
) -> Vec<(WorkspaceId, Bounds<gpui_kit::Pixels>)> {
    let (w, h) = thumbnail_size(width, height, ids.len());
    if w <= 0. || h <= 0. {
        return Vec::new();
    }
    let columns = (((width - 2. * PADDING + GAP + 0.01) / (w + GAP)).floor() as usize).max(1);
    let rows = ids.len().div_ceil(columns);
    let top = (height - (rows as f32 * (h + GAP) - GAP)) / 2.;
    ids.chunks(columns)
        .enumerate()
        .flat_map(|(row, ids)| {
            let left = (width - (ids.len() as f32 * (w + GAP) - GAP)) / 2.;
            ids.iter().enumerate().map(move |(column, id)| {
                (
                    *id,
                    Bounds::new(
                        gpui_kit::point(
                            px(left + column as f32 * (w + GAP)),
                            px(top + row as f32 * (h + GAP)),
                        ),
                        size(px(w), px(h)),
                    ),
                )
            })
        })
        .collect()
}

fn thumbnail_size(width: f32, height: f32, count: usize) -> (f32, f32) {
    let width = width - 2. * PADDING;
    let height = height - 2. * PADDING - 1.;
    let card_height = (1..=count)
        .map(|columns| {
            let rows = count.div_ceil(columns);
            let horizontal = ((width + GAP) / columns as f32 - GAP) / CARD_ASPECT_RATIO;
            let vertical = (height + GAP) / rows as f32 - GAP;
            horizontal.min(vertical)
        })
        .fold(0., f32::max);
    (card_height * CARD_ASPECT_RATIO, card_height)
}

struct DragStrip {
    shell: Entity<ShellApp>,
    width: f32,
    height: f32,
    slide: Slide,
    _subscription: Subscription,
}

impl Render for DragStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = self.shell.read(cx);
        let tokens = &shell.surface_tokens(NAMESPACE, None, window);
        let state = shell.state();
        let (tint, ink, secondary) = materials::frost_palette(tokens);
        let progress = if tokens.preferences().reduced_motion {
            1.0
        } else {
            self.slide.progress()
        };
        if progress < 1.0 {
            window.request_animation_frame();
        }
        let drag = &shell.workspace_drag;
        let vertical_offset = self.slide.offset(self.height, progress);
        let mut pane = div()
            .absolute()
            .top(px(vertical_offset))
            .left_0()
            .w(px(self.width))
            .h(px(self.height))
            .bg(pane_fill(tokens))
            .border_b_1()
            .border_color(materials::bar_edge(tokens));

        let hovered = drag.pointer.and_then(|point| drag.hit(point));
        for (id, card) in &drag.cards {
            let id = *id;
            let Some(workspace) = state.workspace(id) else {
                continue;
            };
            let label = workspace
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| workspace.number().to_string());
            let active = state.active_workspace() == Some(id);
            let mut miniature = div().relative().w_full().flex_1().overflow_hidden();
            for rect in shell
                .workspace_drag
                .rectangles
                .iter()
                .filter(|rect| rect.workspace == id.value())
            {
                miniature = miniature.child(
                    div()
                        .absolute()
                        .left(gpui_kit::relative(rect.position[0]))
                        .top(gpui_kit::relative(rect.position[1]))
                        .w(gpui_kit::relative(rect.size[0]))
                        .h(gpui_kit::relative(rect.size[1]))
                        .rounded(px(2.))
                        .border_1()
                        .border_color(materials::bar_edge(tokens))
                        .bg(gpui_kit::rgba(0xffffff24))
                        .text_color(secondary)
                        .text_size(px(6.))
                        .overflow_hidden()
                        .when_some(drag.images.get(&rect.address).cloned(), |tile, image| {
                            tile.child(
                                img(gpui_kit::ImageSource::Render(image))
                                    .size_full()
                                    .object_fit(gpui_kit::ObjectFit::Fill),
                            )
                        })
                        .when(!drag.images.contains_key(&rect.address), |tile| {
                            // Like the card label, the title sits on frost
                            // raised until its ink reads.
                            tile.child(div().truncate().bg(tint).child(rect.title.clone()))
                        }),
                );
            }
            pane = pane.child(
                div()
                    .absolute()
                    .left(card.origin.x)
                    .top(card.origin.y)
                    .w(card.size.width)
                    .h(card.size.height)
                    .flex()
                    .flex_col()
                    .bg(gpui_kit::rgba(0xffffff16))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if hovered == Some(id) || active {
                        materials::focus_color(tokens)
                    } else {
                        materials::bar_edge(tokens)
                    })
                    .overflow_hidden()
                    .child(miniature)
                    .child(
                        // The label sits on frost raised until its designed
                        // ink reads, because the pane alone is too thin.
                        div()
                            .px_1()
                            .bg(tint)
                            .text_color(ink)
                            .text_size(px(10.))
                            .truncate()
                            .child(label),
                    ),
            );
        }
        div()
            .size_full()
            .font(materials::ui_font(cx))
            .relative()
            .overflow_hidden()
            .child(pane)
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::theme::{MIN_TEXT_CONTRAST, Meniscus, Preferences};

    #[test]
    fn test_ui_workspace_drag_shrink_progress_overshoots_and_settles_at_target() -> Result<()> {
        // -- Exec & Check
        let drag = Tokens::default().motion.drag;
        assert_eq!(shrink_progress(0., DEFAULT_ELASTICITY, &drag), 0.);
        assert!(shrink_progress(0.2, DEFAULT_ELASTICITY, &drag) > 1.);
        assert!(shrink_progress(0.2, 0, &drag) < 1.);
        assert_eq!(shrink_progress(drag.settle.as_secs_f32(), 100, &drag), 1.);

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_hit_uses_bar_output_cards_and_excludes_gaps() -> Result<()> {
        // -- Setup & Fixtures
        let ids = [WorkspaceId::new(1), WorkspaceId::new(2)];
        let drag = WorkspaceDrag {
            cards: card_layout(1200., 180., ids.to_vec()),
            origin: Some([-1200., 200.]),
            pane_size: [1200., 180.],
            ..Default::default()
        };
        let card = drag.cards[1].1;
        let x = f32::from(card.origin.x);
        let y = f32::from(card.origin.y);

        // -- Exec
        let point = drag
            .local_point(Some([x - 1199., y + 201.]))
            .ok_or("Should map the pointer into the pane")?;

        // -- Check
        assert_eq!(drag.hit(point), Some(ids[1]));
        assert_eq!(drag.hit([x - GAP / 2., y + 1.]), None);
        assert_eq!(drag.hit([x + 1., 181.]), None);

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_thumbnail_size_shares_pane_and_wraps_when_needed() -> Result<()> {
        // -- Exec & Check
        let (width, height) = thumbnail_size(1440., 180., 3);
        assert_eq!(height, 155.);
        assert!(3. * width + 2. * GAP < 1440. - 2. * PADDING);

        let (width, height) = thumbnail_size(600., 180., 12);
        assert!(12. * width + 11. * GAP > 600.);
        assert!(2. * height + GAP <= 180. - 2. * PADDING);

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_window_request_native_preview_once_per_entry() -> Result<()> {
        // -- Setup & Fixtures
        let mut drag = dragging_window();
        let motion = Tokens::default().motion.drag;
        let now = Instant::now();

        // -- Exec & Check
        let preview = drag
            .window_request(INSIDE, true, &motion, false, DEFAULT_ELASTICITY, now)
            .ok_or("Should preview the window on entry")?;
        assert_eq!(
            preview,
            WindowRequest::Preview {
                address: "0xabc".to_owned()
            }
        );
        drag.record_queued(&preview);
        assert_eq!(
            drag.window_request(INSIDE, true, &motion, false, DEFAULT_ELASTICITY, now),
            None
        );

        let restore = drag
            .window_request(OUTSIDE, true, &motion, false, DEFAULT_ELASTICITY, now)
            .ok_or("Should restore the window on exit")?;
        assert_eq!(restore, WindowRequest::Restore);
        drag.record_queued(&restore);
        assert_eq!(
            drag.window_request(OUTSIDE, true, &motion, false, DEFAULT_ELASTICITY, now),
            None
        );

        assert_eq!(
            drag.window_request(INSIDE, true, &motion, false, DEFAULT_ELASTICITY, now),
            Some(preview)
        );

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_window_request_repeats_until_queued() -> Result<()> {
        // -- Setup & Fixtures
        let mut drag = dragging_window();
        let motion = Tokens::default().motion.drag;
        let now = Instant::now();

        // -- Exec & Check
        // A full command queue rejects the request, so nothing is recorded.
        let request = drag.window_request(INSIDE, true, &motion, false, DEFAULT_ELASTICITY, now);
        assert!(request.is_some());
        assert_eq!(
            drag.window_request(INSIDE, true, &motion, false, DEFAULT_ELASTICITY, now),
            request
        );

        drag.record_queued(&WindowRequest::Preview {
            address: "0xabc".to_owned(),
        });
        let restore = drag.window_request(OUTSIDE, true, &motion, false, DEFAULT_ELASTICITY, now);
        assert_eq!(restore, Some(WindowRequest::Restore));
        assert_eq!(
            drag.window_request(OUTSIDE, true, &motion, false, DEFAULT_ELASTICITY, now),
            restore
        );

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_window_request_fallback_shrinks_until_settled() -> Result<()> {
        // -- Setup & Fixtures
        let mut drag = dragging_window();
        let motion = Tokens::default().motion.drag;
        let start = Instant::now();
        let shrink = |started, progress, settled| WindowRequest::Shrink {
            address: "0xabc".to_owned(),
            started,
            progress,
            settled,
        };

        // -- Exec & Check
        let first = drag
            .window_request(INSIDE, false, &motion, false, DEFAULT_ELASTICITY, start)
            .ok_or("Should start the shrink on entry")?;
        assert_eq!(first, shrink(start, 0., false));
        drag.record_queued(&first);

        let later = start + Duration::from_millis(200);
        let bounce = drag
            .window_request(INSIDE, false, &motion, false, DEFAULT_ELASTICITY, later)
            .ok_or("Should keep shrinking while the spring moves")?;
        let WindowRequest::Shrink {
            started, progress, ..
        } = bounce
        else {
            return Err("Should keep shrinking while the spring moves".into());
        };
        assert_eq!(started, start);
        assert!(progress > 1., "the spring overshoots: {progress}");
        drag.record_queued(&bounce);

        let settle = start + motion.settle;
        let last = drag
            .window_request(INSIDE, false, &motion, false, DEFAULT_ELASTICITY, settle)
            .ok_or("Should send the settled size")?;
        assert_eq!(last, shrink(start, 1., true));
        drag.record_queued(&last);
        assert_eq!(
            drag.window_request(
                INSIDE,
                false,
                &motion,
                false,
                DEFAULT_ELASTICITY,
                settle + Duration::from_millis(100)
            ),
            None
        );

        assert_eq!(
            drag.window_request(OUTSIDE, false, &motion, false, DEFAULT_ELASTICITY, settle),
            Some(WindowRequest::Restore)
        );

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_window_request_reduced_motion_shrinks_at_once() -> Result<()> {
        // -- Setup & Fixtures
        let drag = dragging_window();
        let motion = Tokens::default().motion.drag;
        let now = Instant::now();

        // -- Exec
        let request = drag.window_request(INSIDE, false, &motion, true, DEFAULT_ELASTICITY, now);

        // -- Check
        assert_eq!(
            request,
            Some(WindowRequest::Shrink {
                address: "0xabc".to_owned(),
                started: now,
                progress: 1.,
                settled: true,
            })
        );

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_window_request_without_address_leaves_window_alone() -> Result<()> {
        // -- Setup & Fixtures
        let drag = WorkspaceDrag {
            address: None,
            ..dragging_window()
        };
        let motion = Tokens::default().motion.drag;
        let now = Instant::now();

        // -- Exec & Check
        for native_preview in [true, false] {
            assert_eq!(
                drag.window_request(
                    INSIDE,
                    native_preview,
                    &motion,
                    false,
                    DEFAULT_ELASTICITY,
                    now
                ),
                None
            );
        }

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_pane_fill_stays_solid_when_transparency_is_unwanted() -> Result<()> {
        // -- Setup & Fixtures
        let solid = [
            Preferences {
                reduced_transparency: true,
                ..Default::default()
            },
            Preferences {
                high_contrast: true,
                ..Default::default()
            },
        ];

        // -- Exec & Check
        for preferences in solid {
            let tokens = Tokens::new(Meniscus::default(), preferences);
            assert_eq!(pane_fill(&tokens).a, 1., "{preferences:?}");
        }
        let see_through = Meniscus::default().frost.see_through_opacity;
        let thin = materials::to_color(pane_fill(&Tokens::default()));
        assert!(thin.alpha <= see_through.alpha(), "{thin}");

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_pane_fill_needs_text_backing_for_readable_inks() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let (text_backing, ink, secondary) = materials::frost_palette(&tokens);

        // -- Exec & Check
        // Card labels use `ink`, and the titles of uncaptured windows
        // `secondary`. The backing rises until the darkest ink reads, and
        // the secondary text takes that ink where its own would not read.
        let inks = [ink, secondary].map(materials::to_color);
        assert_eq!(inks, [tokens.colors.ink, tokens.text.frost_2]);
        // A black wallpaper is the darkest backdrop the strip can cover.
        for ink in inks {
            let thin = ink.contrast_ratio(over_black(pane_fill(&tokens)));
            assert!(thin < MIN_TEXT_CONTRAST, "{ink} on the pane: {thin}");
            let backed = ink.contrast_ratio(over_black(text_backing));
            assert!(
                backed >= MIN_TEXT_CONTRAST,
                "{ink} on the backing: {backed}"
            );
        }

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_set_rectangles_leaves_out_dragged_window() -> Result<()> {
        // -- Setup & Fixtures
        let mut drag = dragging_window();
        let rectangles = vec![
            rectangle("0xabc", 1),
            rectangle("0x1", 1),
            rectangle("0x2", 2),
        ];

        // -- Exec
        drag.set_rectangles(rectangles);

        // -- Check
        let addresses: Vec<_> = drag.rectangles.iter().map(|rect| &rect.address).collect();
        assert_eq!(addresses, ["0x1", "0x2"]);
        assert_eq!(drag.capture_addresses(), ["0x1", "0x2"]);

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_capture_addresses_skips_repeats_and_stops_at_limit() -> Result<()> {
        // -- Setup & Fixtures
        let mut drag = dragging_window();
        let mut rectangles = vec![rectangle("0x1", 1), rectangle("0x1", 2)];
        rectangles.extend((2..=20).map(|window| rectangle(&format!("0x{window:x}"), 1)));
        drag.set_rectangles(rectangles);

        // -- Exec
        let addresses = drag.capture_addresses();

        // -- Check
        let expected: Vec<_> = (1..=MAX_CAPTURES)
            .map(|window| format!("0x{window:x}"))
            .collect();
        assert_eq!(addresses, expected);

        Ok(())
    }

    #[test]
    fn test_ui_workspace_drag_missing_miniatures_report_warns_once_for_every_window() -> Result<()>
    {
        // -- Setup & Fixtures
        crate::services::test_log::start();
        let mut missing = MissingMiniatures::default();
        let failures = [
            CaptureStatus::Unavailable {
                reason: crate::Error::custom("no capture protocol").into(),
            },
            CaptureStatus::Error(crate::Error::custom("the buffer was lost").into()),
            CaptureStatus::SourceClosed,
        ];
        // Only this test's records carry these addresses.
        let addresses = ["0x7e57a001", "0x7e57a002", "0x7e57a003"];

        // -- Exec
        // The captures of three windows fail, each on another frame.
        for (status, address) in failures.into_iter().zip(addresses) {
            let reason = capture_failure(status).ok_or("Should end the capture")?;
            missing.add(address, reason);
        }
        missing.report();
        // A drag that draws every miniature reports nothing.
        MissingMiniatures::default().report();

        // -- Check
        assert_eq!(capture_failure(CaptureStatus::Starting), None);
        let warnings = crate::services::test_log::warnings_with("0x7e57a00");
        assert_eq!(
            warnings,
            [
                "the workspace drag shows 3 windows without a miniature, the first of them 0x7e57a001: no capture protocol"
            ]
        );

        Ok(())
    }

    // -- Test Support

    const INSIDE: Option<[f32; 2]> = Some([600., 90.]);
    const OUTSIDE: Option<[f32; 2]> = Some([600., 400.]);

    /// A drag of window `0xabc` over a 1200 × 180 pane.
    fn dragging_window() -> WorkspaceDrag {
        WorkspaceDrag {
            address: Some("0xabc".to_owned()),
            pane_size: [1200., 180.],
            ..Default::default()
        }
    }

    /// A window `address` that fills workspace `workspace`.
    fn rectangle(address: &str, workspace: u64) -> WorkspaceRectangle {
        WorkspaceRectangle {
            address: address.to_owned(),
            workspace,
            position: [0., 0.],
            size: [1., 1.],
            title: format!("window {address}"),
        }
    }

    /// The color `tint` shows over a black backdrop.
    fn over_black(tint: gpui_kit::Rgba) -> crate::theme::Color {
        materials::to_color(gpui_kit::Rgba {
            r: tint.r * tint.a,
            g: tint.g * tint.a,
            b: tint.b * tint.a,
            a: 1.,
        })
    }
}

// endregion: --- Tests
