//! Bottom dock for workspaces enabled by the floating-workspace toggle.

use super::*;
use crate::theme::DockMotion;
use gpui_kit::assets::IconName;
use std::time::Instant;

/// The layer-shell namespace of the dock.
const NAMESPACE: &str = "rshell-dock";
const TILE_WIDTH: u32 = 44;
const DOCK_HEIGHT: f32 = 60.;
const DOCK_BOTTOM: f32 = 12.;
const EDGE_HEIGHT: f32 = 3.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Surface {
    Dock,
    Edge,
}

#[derive(Default)]
pub(super) struct EdgeReveal {
    revealed: bool,
    deadline: Option<Instant>,
}

impl EdgeReveal {
    fn hover(&mut self, surface: Surface, hovered: bool, now: Instant, timing: &DockMotion) {
        self.deadline = match (surface, hovered) {
            (Surface::Edge, true) => Some(now + timing.reveal_delay),
            (Surface::Dock, false) => Some(now + timing.hide_delay),
            _ => None,
        };
    }

    fn surface(&mut self, now: Instant, timing: &DockMotion) -> Surface {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.revealed = !self.revealed;
            self.deadline = self.revealed.then_some(now + timing.enter_timeout);
        }
        if self.revealed {
            Surface::Dock
        } else {
            Surface::Edge
        }
    }
}

impl ShellApp {
    pub(super) fn sync_dock(&mut self, workspace_enabled: bool, cx: &mut Context<Self>) {
        let config = &self.shell_config.shell;
        let placement = if config.show_dock
            && self.availability.command_session().is_some()
            && workspace_enabled
        {
            let apps = self.dock_apps.len().min(config.dock_max_items as usize);
            let tiles = (apps + usize::from(config.show_launcher)) as u32;
            self.focused_display_id(cx)
                .filter(|_| tiles > 0)
                .map(|display| (display, 16 + tiles * TILE_WIDTH + (tiles - 1) * 6))
        } else {
            None
        };
        let Some((display, width)) = placement else {
            self.close_dock(cx);
            return;
        };
        let edge_reveal = config.dock_edge_reveal;
        if !edge_reveal
            || self
                .dock_target
                .is_some_and(|(current, _, _, _)| current != display)
        {
            self.dock_reveal = EdgeReveal::default();
        }
        let surface = if edge_reveal {
            self.dock_reveal
                .surface(Instant::now(), &self.tokens.motion.dock)
        } else {
            Surface::Dock
        };
        let target = Some((display, width, surface, edge_reveal));
        if target == self.dock_target {
            return;
        }
        self.close_dock_window(cx);
        let Some(display_bounds) = cx
            .displays()
            .into_iter()
            .find(|d| d.id() == display)
            .map(|d| d.bounds())
        else {
            return;
        };

        let request = DeferredWindowRequest::default();
        self.dock_target = target;
        self.dock_request = Some(request.clone());
        let shell = cx.entity();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                display_bounds.origin,
                size(
                    px(width as f32).min(display_bounds.size.width),
                    px(if surface == Surface::Edge {
                        EDGE_HEIGHT
                    } else {
                        DOCK_HEIGHT
                    }),
                ),
            ))),
            display_id: Some(display),
            titlebar: None,
            focus: false,
            window_background: if surface == Surface::Edge {
                WindowBackgroundAppearance::Transparent
            } else {
                materials::glass_window_background(&self.tokens)
            },
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: if surface == Surface::Edge {
                    "rshell-dock-edge"
                } else {
                    NAMESPACE
                }
                .to_owned(),
                layer: layer_shell::Layer::Top,
                anchor: layer_shell::Anchor::BOTTOM,
                exclusive_zone: Some(px(-1.)),
                margin: Some((
                    px(0.),
                    px(0.),
                    px(if edge_reveal { 0. } else { DOCK_BOTTOM }),
                    px(0.),
                )),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        defer_window_open(
            cx,
            request,
            "dock",
            options,
            move |_, cx| {
                cx.new(|cx| {
                    let subscription = cx.observe(&shell, |_, _, cx| cx.notify());
                    Dock {
                        shell,
                        surface,
                        _subscription: subscription,
                    }
                })
            },
            |shell, handle| {
                shell.dock_request = None;
                shell.dock_window = Some(handle);
            },
            |shell| {
                shell.dock_request = None;
                shell.failure_history.record(
                    "Open the dock",
                    crate::Error::custom("could not open the layer surface"),
                );
            },
        );
    }

    pub(super) fn close_dock(&mut self, cx: &mut Context<Self>) {
        self.dock_reveal = EdgeReveal::default();
        self.close_dock_window(cx);
    }

    fn close_dock_window(&mut self, cx: &mut Context<Self>) {
        self.dock_target = None;
        if let Some(request) = self.dock_request.take() {
            request.cancel();
        }
        if let Some(window) = self.dock_window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }
}

struct Dock {
    shell: Entity<ShellApp>,
    surface: Surface,
    _subscription: Subscription,
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = cx.listener(|dock, hovered: &bool, window, cx| {
            dock.shell.update(cx, |shell, _| {
                if shell.shell_config.shell.dock_edge_reveal
                    && shell
                        .dock_window
                        .is_some_and(|handle| handle == window.window_handle())
                {
                    let timing = shell.tokens.motion.dock;
                    shell
                        .dock_reveal
                        .hover(dock.surface, *hovered, Instant::now(), &timing);
                }
            });
        });
        if self.surface == Surface::Edge {
            return div()
                .id("dock-edge")
                .size_full()
                .on_hover(hover)
                .into_any_element();
        }
        let shell = self.shell.read(cx);
        let edge_reveal = shell.shell_config.shell.dock_edge_reveal;
        let bottom = if edge_reveal { 0. } else { DOCK_BOTTOM };
        let tokens = shell.surface_tokens(NAMESPACE, None, window);
        materials::set_frost_backdrop(window, &tokens);
        let show_launcher = shell.shell_config.shell.show_launcher;
        let entries: Vec<_> = shell
            .dock_apps
            .iter()
            .take(shell.shell_config.shell.dock_max_items as usize)
            .map(|app| {
                let icon_path = app
                    .desktop_entry
                    .as_deref()
                    .and_then(|id| shell.app_catalog.get(id))
                    .and_then(|entry| entry.icon_path.clone());
                (
                    app.key.clone(),
                    app.name.clone(),
                    icon_path,
                    app.desktop_entry.clone(),
                    app.is_running(),
                )
            })
            .collect();
        let (tint, ink, _) = materials::frost_palette(&tokens);
        let mut dock = div()
            .id("dock")
            .font_features(materials::tabular_numbers())
            .size_full()
            .px_2()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .bg(tint)
            .rounded(px(materials::radius(MaterialType::Frost, &tokens)))
            .border_1()
            .border_color(materials::bar_edge(&tokens))
            .overflow_hidden()
            .when(edge_reveal, |dock| dock.on_hover(hover));
        for (key, name, path, desktop_entry, running) in entries {
            let app = self.shell.clone();
            let pin_shell = self.shell.clone();
            let tooltip = if let Some(id) = &desktop_entry {
                let pinned = shell.shell_config.shell.dock_pins.contains(id);
                format!(
                    "{name} · Right-click to {}",
                    if pinned { "unpin" } else { "pin" }
                )
            } else {
                name.clone()
            };
            let tile = materials::control(key.clone(), &tokens, ControlState::Resting)
                .size(px(TILE_WIDTH as f32))
                .relative()
                .justify_center()
                .aria_label(name)
                .tooltip({
                    let tokens = tokens.clone();
                    move |_, cx| super::bar_tooltip::inline(tooltip.clone(), &tokens, cx)
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    app.update(cx, |shell, cx| {
                        shell.activate_dock_app(&key);
                        cx.notify();
                    })
                }))
                .when_some(desktop_entry, |tile, id| {
                    tile.on_mouse_down(MouseButton::Right, move |_, _, cx| {
                        pin_shell.update(cx, |shell, cx| shell.toggle_dock_pin(&id, cx));
                    })
                })
                .when(running, |tile| {
                    tile.child(
                        div()
                            .absolute()
                            .bottom(px(3.))
                            .left(px(TILE_WIDTH as f32 / 2. - 2.))
                            .size(px(4.))
                            .rounded_full()
                            .bg(materials::focus_color(&tokens)),
                    )
                });
            dock = dock.child(match path {
                Some(path) => tile.child(
                    img(gpui_kit::ImageSource::from(path))
                        .size(px(28.))
                        .object_fit(gpui_kit::ObjectFit::Contain),
                ),
                None => tile.child(system_menu::icon(IconName::AppWindow, ink).size(px(22.))),
            });
        }
        if show_launcher {
            let app = self.shell.clone();
            dock = dock.child(emerge::trigger(
                materials::control("dock-apps", &tokens, ControlState::Resting)
                    .size(px(TILE_WIDTH as f32))
                    .justify_center()
                    .aria_label("Apps")
                    .when(!shell.launcher_visible(), |button| {
                        let tokens = tokens.clone();
                        button.tooltip(move |_, cx| {
                            super::bar_tooltip::inline("Apps".into(), &tokens, cx)
                        })
                    })
                    .child(system_menu::icon(IconName::Grid2x2, ink).size(px(22.))),
                cx,
                move |_, bounds, window, cx| {
                    let viewport = window.viewport_size();
                    let anchor = emerge::OverlayAnchor::new(bounds, window, cx, app.read(cx)).map(
                        |anchor| {
                            anchor.offset(|output| {
                                gpui_kit::point(
                                    (output.width - viewport.width) / 2.,
                                    output.height - viewport.height - px(bottom),
                                )
                            })
                        },
                    );
                    app.update(cx, |shell, cx| shell.toggle_launcher(anchor, cx));
                },
            ));
        }
        dock.into_any_element()
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_app_dock_hover_requires_edge_dwell_and_hides_after_leave() -> Result<()> {
        // -- Setup & Fixtures
        let now = Instant::now();
        let mut reveal = EdgeReveal::default();
        let timing = Tokens::default().motion.dock;

        // -- Exec & Check
        reveal.hover(Surface::Edge, true, now, &timing);
        assert_eq!(reveal.surface(now, &timing), Surface::Edge);
        reveal.hover(Surface::Edge, false, now, &timing);
        assert_eq!(
            reveal.surface(now + timing.reveal_delay, &timing),
            Surface::Edge
        );
        reveal.hover(Surface::Edge, true, now, &timing);
        let shown = now + timing.reveal_delay;
        assert_eq!(reveal.surface(shown, &timing), Surface::Dock);
        reveal.hover(Surface::Dock, true, shown, &timing);
        let left = shown + timing.enter_timeout;
        assert_eq!(reveal.surface(left, &timing), Surface::Dock);
        reveal.hover(Surface::Dock, false, left, &timing);
        assert_eq!(
            reveal.surface(left + timing.hide_delay, &timing),
            Surface::Edge
        );

        Ok(())
    }

    #[test]
    fn test_app_dock_surface_remaps_to_edge_when_pointer_misses_dock() -> Result<()> {
        // -- Setup & Fixtures
        let now = Instant::now();
        let mut reveal = EdgeReveal::default();
        let timing = Tokens::default().motion.dock;

        // -- Exec
        reveal.hover(Surface::Edge, true, now, &timing);

        // -- Check
        let shown = now + timing.reveal_delay;
        assert_eq!(reveal.surface(shown, &timing), Surface::Dock);
        assert_eq!(
            reveal.surface(shown + timing.enter_timeout, &timing),
            Surface::Edge
        );

        Ok(())
    }
}

// endregion: --- Tests
