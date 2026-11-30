//! Input-transparent workspace thumbnails shown during a compositor drag.

use super::*;
use crate::capture::frame_to_thumbnail;
use crate::services::hyprland::{self, WorkspaceRectangle};
use gpui_kit::RenderImage;
use std::{sync::Arc, time::Instant};

const PANE_HEIGHT_RATIO: f32 = 0.20;
const CARD_ASPECT_RATIO: f32 = 1.6;
const GAP: f32 = 10.;
const PADDING: f32 = 12.;
const MOTION_SECONDS: f32 = 0.18;
const SHRINK_SETTLE_SECONDS: f32 = 0.55;
pub(super) const DEFAULT_ELASTICITY: u8 = 50;

fn shrink_progress(elapsed: f32, elasticity: u8) -> f32 {
    if elapsed >= SHRINK_SETTLE_SECONDS {
        return 1.;
    }
    let damping_ratio = 1. - (f32::from(elasticity) / 100.) * 0.6;
    gpui_kit::SpringConfig::new(484., 44. * damping_ratio, 1.)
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
pub(super) struct WorkspaceDrag {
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
    started: Option<Instant>,
    cards: Vec<(WorkspaceId, Bounds<gpui_kit::Pixels>)>,
}

impl WorkspaceDrag {
    pub(super) fn window(&self) -> Option<AnyWindowHandle> {
        self.window
    }

    pub(super) fn accepts(&self, generation: u64) -> bool {
        generation == self.generation && (self.pending.is_some() || self.window.is_some())
    }
}

impl ShellApp {
    pub(super) fn show_workspace_drag(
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
        let started = Instant::now();
        self.workspace_drag.started = (!self.tokens.preferences.reduced_motion).then_some(started);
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
                namespace: "rshell-workspace-drag".to_owned(),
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
                    started,
                })
            },
            |shell, handle| {
                shell.workspace_drag.pending = None;
                shell.workspace_drag.window = Some(handle);
            },
            |shell| shell.workspace_drag.pending = None,
        );
        let _ = self.session.refresh_drag_layout(session, generation);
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
                        let drag = &mut shell.workspace_drag;
                        let inside = pointer.is_some_and(|[x, y]| {
                            (0. ..drag.pane_size[0]).contains(&x)
                                && (0. ..drag.pane_size[1]).contains(&y)
                        });
                        if let Some(address) = drag.address.as_deref().filter(|_| inside) {
                            if native_preview {
                                if !drag.requested_shrink
                                    && shell
                                        .session
                                        .preview_drag_window(
                                            session,
                                            generation,
                                            address,
                                            shell.drag_elasticity,
                                            shell.tokens.preferences.reduced_motion,
                                        )
                                        .is_ok()
                                {
                                    drag.requested_shrink = true;
                                }
                            } else if !drag.requested_shrink || drag.shrink_started.is_some() {
                                let started = drag.shrink_started.unwrap_or_else(Instant::now);
                                let elapsed = started.elapsed().as_secs_f32();
                                let finished = shell.tokens.preferences.reduced_motion
                                    || elapsed >= SHRINK_SETTLE_SECONDS;
                                let progress = if finished {
                                    1.
                                } else {
                                    shrink_progress(elapsed, shell.drag_elasticity)
                                };
                                if shell
                                    .session
                                    .set_drag_shrunk(
                                        session,
                                        generation,
                                        address,
                                        global_pointer,
                                        progress,
                                    )
                                    .is_ok()
                                {
                                    drag.requested_shrink = true;
                                    drag.shrink_started = (!finished).then_some(started);
                                }
                            }
                        } else if drag.requested_shrink
                            && shell
                                .session
                                .try_restore_drag_window(generation, Some(global_pointer))
                                .is_ok()
                        {
                            drag.requested_shrink = false;
                            drag.shrink_started = None;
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

    pub(super) fn close_workspace_drag(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn finish_workspace_drag(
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
            self.osd.set(format!("Could not move window: {error}"));
        }
        self.close_workspace_drag(cx);
    }

    pub(super) fn update_drag_rectangles(
        &mut self,
        mut rectangles: Vec<WorkspaceRectangle>,
        cx: &mut Context<Self>,
    ) {
        let generation = self.workspace_drag.generation;
        rectangles.retain(|rect| Some(&rect.address) != self.workspace_drag.address.as_ref());
        let mut addresses = Vec::new();
        for rect in &rectangles {
            if addresses.len() == 12 {
                break;
            }
            if !addresses.contains(&rect.address) {
                addresses.push(rect.address.clone());
            }
        }
        self.workspace_drag.rectangles = rectangles;
        cx.notify();
        // Keep the number of compositor capture sessions bounded. Each worker
        // stops after the first frame, and all workers stop when the drag ends.
        cx.spawn(async move |shell, cx| {
            let mut pending = Vec::new();
            for address in addresses {
                let Some(window) = address
                    .strip_prefix("0x")
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok())
                else {
                    continue;
                };
                if let Ok((controller, frames, statuses)) =
                    CaptureController::start(CaptureOptions {
                        target_address: Some(window),
                        ..Default::default()
                    })
                {
                    pending.push((address, controller, frames, statuses));
                }
            }
            let deadline = Instant::now() + Duration::from_secs(3);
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
                    !statuses.try_iter().any(|status| {
                        matches!(
                            status,
                            CaptureStatus::Unavailable { .. }
                                | CaptureStatus::Error(_)
                                | CaptureStatus::SourceClosed
                        )
                    })
                });
                let images = if ready.is_empty() {
                    Vec::new()
                } else {
                    cx.background_executor()
                        .spawn(async move {
                            ready
                                .into_iter()
                                .filter_map(|(address, frame)| {
                                    frame_to_thumbnail(&frame)
                                        .ok()
                                        .map(|image| (address, image))
                                })
                                .collect::<Vec<_>>()
                        })
                        .await
                };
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
        })
        .detach();
    }
}

impl WorkspaceDrag {
    fn local_point(&self, point: Option<[f32; 2]>) -> Option<[f32; 2]> {
        let [x, y] = point?;
        let [left, top] = self.origin?;
        Some([x - left, y - top])
    }

    fn hit(&self, [x, y]: [f32; 2]) -> Option<WorkspaceId> {
        if !(0. ..self.pane_size[1]).contains(&y) {
            return None;
        }
        let offset = self.started.map_or(0., |started| {
            slide_offset(self.pane_size[1], slide_progress(started))
        });
        self.cards
            .iter()
            .find(|(_, card)| card.contains(&gpui_kit::point(px(x), px(y - offset))))
            .map(|(id, _)| *id)
    }
}

fn slide_progress(started: Instant) -> f32 {
    (started.elapsed().as_secs_f32() / MOTION_SECONDS).min(1.)
}

fn slide_offset(height: f32, progress: f32) -> f32 {
    -height * (1. - progress).powi(3)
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
    started: Instant,
    _subscription: Subscription,
}

impl Render for DragStrip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = self.shell.read(cx);
        let tokens = shell.tokens();
        let state = shell.state();
        let (tint, ink, secondary) = materials::frost_palette(tokens);
        let progress = if tokens.preferences.reduced_motion {
            1.0
        } else {
            slide_progress(self.started)
        };
        if progress < 1.0 {
            window.request_animation_frame();
        }
        let drag = &shell.workspace_drag;
        let vertical_offset = slide_offset(self.height, progress);
        // The native window is drawn below the layer surface. Keep the
        // strip translucent so that window remains visible during the drag.
        let mut pane = div()
            .absolute()
            .top(px(vertical_offset))
            .left_0()
            .w(px(self.width))
            .h(px(self.height))
            .bg(gpui_kit::Rgba {
                a: tint.a.min(0.20),
                ..tint
            })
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
                            tile.child(div().truncate().child(rect.title.clone()))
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
                        div()
                            .px_1()
                            .text_color(ink)
                            .text_size(px(10.))
                            .truncate()
                            .child(label),
                    ),
            );
        }
        div()
            .size_full()
            .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
            .font_features(materials::tabular_numbers())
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

    #[test]
    fn test_app_workspace_drag_shrink_progress_overshoots_and_settles_at_target() -> Result<()> {
        // -- Exec & Check
        assert_eq!(shrink_progress(0., DEFAULT_ELASTICITY), 0.);
        assert!(shrink_progress(0.2, DEFAULT_ELASTICITY) > 1.);
        assert!(shrink_progress(0.2, 0) < 1.);
        assert_eq!(shrink_progress(SHRINK_SETTLE_SECONDS, 100), 1.);

        Ok(())
    }

    #[test]
    fn test_app_workspace_drag_hit_uses_bar_output_cards_and_excludes_gaps() -> Result<()> {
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
    fn test_app_workspace_drag_thumbnail_size_shares_pane_and_wraps_when_needed() -> Result<()> {
        // -- Exec & Check
        let (width, height) = thumbnail_size(1440., 180., 3);
        assert_eq!(height, 155.);
        assert!(3. * width + 2. * GAP < 1440. - 2. * PADDING);

        let (width, height) = thumbnail_size(600., 180., 12);
        assert!(12. * width + 11. * GAP > 600.);
        assert!(2. * height + GAP <= 180. - 2. * PADDING);

        Ok(())
    }
}

// endregion: --- Tests
