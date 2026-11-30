//! Noninteractive tooltip surfaces below the top bar.

use super::*;
use gpui_kit::{Div, Pixels, Stateful};

/// The layer-shell namespace of a bar tooltip.
const NAMESPACE: &str = "rshell-tooltip";

#[derive(Default)]
pub(super) struct BarTooltip {
    target: Option<&'static str>,
    generation: u64,
    window: Option<AnyWindowHandle>,
}

pub(crate) fn attach(
    control: Stateful<Div>,
    id: &'static str,
    label: String,
    cx: &Context<ShellApp>,
) -> Stateful<Div> {
    control
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|shell, _, _, cx| shell.close_bar_tooltip(cx)),
        )
        .on_hover(cx.listener(move |shell, hovered, window, cx| {
            if *hovered {
                shell.schedule_bar_tooltip(id, label.clone(), window, cx);
            } else if shell.bar_tooltip.target == Some(id) {
                shell.close_bar_tooltip(cx);
            }
        }))
}

impl ShellApp {
    pub(super) fn close_bar_tooltip(&mut self, cx: &mut Context<Self>) {
        self.bar_tooltip.generation = self.bar_tooltip.generation.wrapping_add(1);
        self.bar_tooltip.target = None;
        if let Some(handle) = self.bar_tooltip.window.take() {
            self.remove_popup(handle, cx);
        }
    }

    fn schedule_bar_tooltip(
        &mut self,
        id: &'static str,
        label: String,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.close_bar_tooltip(cx);
        let Some(display) = window.display(cx) else {
            return;
        };
        let display_id = display.id();
        let width = window.viewport_size().width;
        let x = window.mouse_position().x;
        self.bar_tooltip.target = Some(id);
        let generation = self.bar_tooltip.generation;
        let delay = self.tokens.motion.tooltip_delay;
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(delay).await;
            cx.update(move |cx| {
                let Some(shell) = weak.upgrade() else {
                    return;
                };
                let state = shell.read(cx);
                if state.bar_tooltip.generation != generation
                    || state.system_menu_window.is_some()
                    || state.launcher_visible()
                    || state.overview_visible()
                    || state.clipboard_window.is_some()
                {
                    return;
                }
                let w = px(24. + label.chars().count() as f32 * 7.)
                    .clamp(px(56.), width.min(px(360.)).max(px(56.)));
                let left = (x - w / 2.).clamp(px(0.), (width - w).max(px(0.)));
                let top = px(top_bar::BAR_HEIGHT + 6.);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        gpui_kit::point(left, top),
                        size(w, px(30.)),
                    ))),
                    titlebar: None,
                    focus: false,
                    display_id: Some(display_id),
                    window_background: WindowBackgroundAppearance::Transparent,
                    kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                        namespace: NAMESPACE.into(),
                        layer: layer_shell::Layer::Overlay,
                        anchor: layer_shell::Anchor::TOP | layer_shell::Anchor::LEFT,
                        exclusive_zone: Some(px(-1.)),
                        margin: Some((top, px(0.), px(0.), left)),
                        keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                if let Ok(handle) = cx.open_window(options, |window, cx| {
                    window.set_input_region(Some(&[]));
                    cx.new(|_| Tooltip {
                        place: Place::Layer(shell.clone()),
                        label,
                        width: w,
                    })
                }) {
                    shell.update(cx, |shell, _| {
                        shell.bar_tooltip.window = Some(handle.into())
                    });
                }
            });
        })
        .detach();
    }
}

struct Tooltip {
    place: Place,
    label: String,
    width: Pixels,
}

/// Where a tooltip is drawn, which decides the tokens it draws with.
enum Place {
    /// On its own layer surface, with the tokens the shell has for it now.
    Layer(Entity<ShellApp>),

    /// Inside a frost panel, with that panel's tokens.
    Panel(Box<Tokens>),
}

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = match &self.place {
            Place::Layer(shell) => {
                let tokens = shell.read(cx).surface_tokens(NAMESPACE, None, window);
                let size = window.viewport_size();
                if size.width <= self.width && size.height <= px(30.) {
                    materials::set_frost_backdrop(window, &tokens);
                } else {
                    window.set_background_appearance(WindowBackgroundAppearance::Transparent);
                }
                tokens
            }
            Place::Panel(tokens) => (**tokens).clone(),
        };
        let (tint, ink, _) = materials::frost_palette(&tokens);
        div()
            .w(self.width)
            .h(px(30.))
            .px_2()
            .flex()
            .items_center()
            .justify_center()
            .font(materials::ui_font(cx))
            .bg(tint)
            .text_color(ink)
            .text_size(px(13.))
            .rounded(px(materials::radius(MaterialType::Frost, &tokens)))
            .border_1()
            .border_color(materials::bar_edge(&tokens))
            .child(div().min_w(px(0.)).truncate().child(self.label.clone()))
    }
}

/// A tooltip drawn inside an existing frost panel.
pub(super) fn inline(label: String, tokens: &Tokens, cx: &mut App) -> gpui_kit::AnyView {
    let width = px((24. + label.chars().count() as f32 * 7.).clamp(56., 280.));
    cx.new(|_| Tooltip {
        place: Place::Panel(Box::new(tokens.clone())),
        label,
        width,
    })
    .into()
}
