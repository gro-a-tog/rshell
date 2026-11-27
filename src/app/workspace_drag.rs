//! Input-transparent workspace thumbnails shown during a compositor drag.

use super::*;
use crate::services::hyprland::WorkspaceRectangle;
use std::time::Instant;

const PANE_HEIGHT_RATIO: f32 = 0.20;
const CARD_ASPECT_RATIO: f32 = 1.6;
const GAP: f32 = 10.;
const PADDING: f32 = 12.;
const MOTION_SECONDS: f32 = 0.18;

#[derive(Default)]
pub(super) struct WorkspaceDrag {
    generation: u64,
    pending: Option<DeferredWindowRequest>,
    window: Option<AnyWindowHandle>,
    pub(super) rectangles: Vec<WorkspaceRectangle>,
}

impl WorkspaceDrag {
    pub(super) fn accepts(&self, generation: u64) -> bool {
        generation == self.generation && (self.pending.is_some() || self.window.is_some())
    }
}

impl ShellApp {
    pub(super) fn show_workspace_drag(&mut self, session: u64, cx: &mut Context<Self>) {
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
        let request = DeferredWindowRequest::new();
        self.workspace_drag.generation = self.workspace_drag.generation.wrapping_add(1);
        let generation = self.workspace_drag.generation;
        self.workspace_drag.pending = Some(request.clone());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(0.), px(0.)),
                size(px(width), px(height)),
            ))),
            display_id: Some(target.display_id),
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
                    started: Instant::now(),
                })
            },
            |shell, handle| {
                shell.workspace_drag.pending = None;
                shell.workspace_drag.window = Some(handle);
            },
            |shell| shell.workspace_drag.pending = None,
        );
        let _ = self.session.refresh_drag_layout(session, generation);
    }

    pub(super) fn close_workspace_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.workspace_drag.pending.take() {
            pending.cancel();
        }
        if let Some(handle) = self.workspace_drag.window.take() {
            self.remove_popup(handle, cx);
        }
        self.workspace_drag.rectangles.clear();
    }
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
            (self.started.elapsed().as_secs_f32() / MOTION_SECONDS).min(1.0)
        };
        if progress < 1.0 {
            window.request_animation_frame();
        }
        let (card_width, card_height) =
            thumbnail_size(self.width, self.height, state.workspace_count());
        let vertical_offset = -self.height * (1.0 - progress).powi(3);
        let mut pane = div()
            .absolute()
            .top(px(vertical_offset))
            .left_0()
            .w(px(self.width))
            .h(px(self.height))
            .p(px(PADDING))
            .bg(tint)
            .border_b_1()
            .border_color(materials::bar_edge(tokens))
            .flex()
            .flex_wrap()
            .items_center()
            .content_center()
            .justify_center()
            .gap(px(GAP));

        for workspace in state.workspaces() {
            let id = workspace.id();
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
                        .child(div().truncate().child(rect.title.clone())),
                );
            }
            pane = pane.child(
                div()
                    .w(px(card_width))
                    .h(px(card_height))
                    .flex()
                    .flex_col()
                    .bg(gpui_kit::rgba(0xffffff16))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if active {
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
            .relative()
            .overflow_hidden()
            .child(pane)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_share_the_pane_and_wrap_when_needed() {
        let (width, height) = thumbnail_size(1440., 180., 3);
        assert_eq!(height, 155.);
        assert!(3. * width + 2. * GAP < 1440. - 2. * PADDING);

        let (width, height) = thumbnail_size(600., 180., 12);
        assert!(12. * width + 11. * GAP > 600.);
        assert!(2. * height + GAP <= 180. - 2. * PADDING);
    }
}
