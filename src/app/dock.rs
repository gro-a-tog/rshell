//! Bottom dock for workspaces enabled by the floating-workspace toggle.

use super::*;
use gpui_kit::assets::IconName;
use std::path::Path;

const TILE_WIDTH: u32 = 44;
const DOCK_HEIGHT: f32 = 60.;
const DOCK_BOTTOM: f32 = 12.;

impl ShellApp {
    pub(super) fn sync_dock(&mut self, mode_dir: &Path, cx: &mut Context<Self>) {
        let config = &self.shell_config.shell;
        let workspace = self.state().active_workspace();
        let target = if config.show_dock
            && self.availability.command_session().is_some()
            && workspace.is_some_and(|id| mode_dir.join(id.value().to_string()).is_file())
        {
            let apps = self.dock_apps.len().min(config.dock_max_items as usize);
            let tiles = (apps + usize::from(config.show_launcher)) as u32;
            self.focused_display_id(cx)
                .filter(|_| tiles > 0)
                .map(|display| (display, 16 + tiles * TILE_WIDTH + (tiles - 1) * 6))
        } else {
            None
        };
        if target == self.dock_target {
            return;
        }
        self.close_dock(cx);
        let Some((display, width)) = target else {
            return;
        };
        let Some(display_bounds) = cx
            .displays()
            .into_iter()
            .find(|d| d.id() == display)
            .map(|d| d.bounds())
        else {
            return;
        };

        let request = DeferredWindowRequest::new();
        self.dock_target = target;
        self.dock_request = Some(request.clone());
        let shell = cx.entity();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                display_bounds.origin,
                size(
                    px(width as f32).min(display_bounds.size.width),
                    px(DOCK_HEIGHT),
                ),
            ))),
            display_id: Some(display),
            titlebar: None,
            focus: false,
            window_background: materials::glass_window_background(&self.tokens),
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: "rshell-dock".to_owned(),
                layer: layer_shell::Layer::Top,
                anchor: layer_shell::Anchor::BOTTOM,
                exclusive_zone: Some(px(-1.)),
                margin: Some((px(0.), px(0.), px(DOCK_BOTTOM), px(0.))),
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
                shell
                    .failure_history
                    .record("Open the dock", "could not open the layer surface");
            },
        );
    }

    pub(super) fn close_dock(&mut self, cx: &mut Context<Self>) {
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
    _subscription: Subscription,
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = self.shell.read(cx);
        let tokens = shell.tokens().clone();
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
            .overflow_hidden();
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
                                    output.height - viewport.height - px(DOCK_BOTTOM),
                                )
                            })
                        },
                    );
                    app.update(cx, |shell, cx| shell.toggle_launcher(anchor, cx));
                },
            ));
        }
        dock
    }
}
