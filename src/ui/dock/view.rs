//! Bottom dock for workspaces enabled by the floating-workspace toggle.
//!
//! The persistent dock is utility glass. With edge reveal it is frost,
//! because then it exists for seconds (design language 7.1).

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::{
    Bounds, Context, Div, Entity, IntoElement, MouseButton, Render, Stateful, Subscription, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, div, img, layer_shell, prelude::*, px,
    size,
};

use crate::theme::{ControlState, DockMotion, MaterialType, Tokens, materials};
use crate::ui::shell::{DeferredWindowRequest, ShellApp, defer_window_open};
use crate::ui::tooltip::{self, Edge};
use crate::ui::{emerge, system_menu};

/// The layer-shell namespace of the dock.
const NAMESPACE: &str = "rshell-dock";
const TILE_WIDTH: u32 = 44;
const DOCK_HEIGHT: f32 = 60.;
const DOCK_BOTTOM: f32 = 12.;
const EDGE_HEIGHT: f32 = 3.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum Surface {
    Dock,
    Edge,
}

#[derive(Default)]
pub(in crate::ui) struct EdgeReveal {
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
    pub(in crate::ui) fn sync_dock(&mut self, workspace_enabled: bool, cx: &mut Context<Self>) {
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
                        edge_reveal,
                        pointer_over: false,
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

    pub(in crate::ui) fn close_dock(&mut self, cx: &mut Context<Self>) {
        self.dock_reveal = EdgeReveal::default();
        self.close_dock_window(cx);
    }

    fn close_dock_window(&mut self, cx: &mut Context<Self>) {
        self.dock_target = None;
        if let Some(request) = self.dock_request.take() {
            request.cancel();
        }
        if let Some(window) = self.dock_window.take() {
            // A tile's tooltip goes with its dock.
            self.close_tooltip_of(window, cx);
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }
}

struct Dock {
    shell: Entity<ShellApp>,
    surface: Surface,

    /// Whether the dock was opened to be revealed from the screen edge. It
    /// decides the surface's margin and the dock's material.
    edge_reveal: bool,

    /// Whether the pointer is on the surface: from its first motion there
    /// until it leaves.
    pointer_over: bool,
    _subscription: Subscription,
}

/// What the dock is drawn with: its fill, the ink of its symbols, and its
/// rim.
struct Palette {
    fill: gpui_kit::Rgba,
    ink: gpui_kit::Rgba,
    rim: (gpui_kit::Rgba, Option<gpui_kit::Rgba>),
}

impl Dock {
    /// The dock's material: utility glass while it is persistent, and frost
    /// when it is revealed from the screen edge. §7.1
    fn material(&self) -> MaterialType {
        if self.edge_reveal {
            MaterialType::Frost
        } else {
            MaterialType::Utility
        }
    }

    /// The distance between the dock and the bottom edge of its output.
    fn bottom(&self) -> f32 {
        if self.edge_reveal { 0. } else { DOCK_BOTTOM }
    }

    /// Tell the dock when the pointer comes onto `surface`, its root or its
    /// edge strip, and when it leaves. A surface that maps under a resting
    /// pointer hears of it too: the compositor reports the pointer entering,
    /// and GPUI passes that on as a motion.
    fn watch_pointer(surface: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        tooltip::on_pointer(
            surface,
            cx,
            |dock, window, cx| dock.set_pointer_over(true, window, cx),
            |dock, window, cx| dock.set_pointer_over(false, window, cx),
        )
    }

    /// The pointer came onto the surface or left it: start or stop the wait
    /// that reveals or hides the dock, once for each change.
    fn set_pointer_over(&mut self, over: bool, window: &Window, cx: &mut Context<Self>) {
        if self.pointer_over == over {
            return;
        }
        self.pointer_over = over;
        let surface = self.surface;
        self.shell.update(cx, |shell, _| {
            if shell.shell_config.shell.dock_edge_reveal
                && shell
                    .dock_window
                    .is_some_and(|handle| handle == window.window_handle())
            {
                let timing = shell.tokens.motion.dock;
                shell
                    .dock_reveal
                    .hover(surface, over, Instant::now(), &timing);
            }
        });
    }

    /// The fill, ink, and rim of the dock's material. §2.1, §2.3
    fn palette(&self, tokens: &Tokens) -> Palette {
        let meniscus = tokens.meniscus();
        let edge = tokens.fallbacks.edge;
        match self.material() {
            MaterialType::Frost => {
                let (fill, ink, _) = materials::frost_palette(tokens);
                Palette {
                    fill,
                    ink,
                    rim: materials::rim_lines(meniscus.frost.rim, edge, tokens),
                }
            }
            _ => {
                let (fill, _, ink) =
                    materials::resolve_style(ControlState::Resting, MaterialType::Utility, tokens);
                Palette {
                    fill,
                    ink,
                    rim: materials::rim_lines(meniscus.glass.rim, edge, tokens),
                }
            }
        }
    }
}

impl tooltip::Host for Dock {
    fn edge(&self) -> Edge {
        Edge::Bottom {
            margin: self.bottom(),
        }
    }

    fn update_shell(
        &mut self,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut ShellApp, &mut Context<ShellApp>),
    ) {
        self.shell.update(cx, update);
    }
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.surface == Surface::Edge {
            return Self::watch_pointer(div().id("dock-edge").size_full(), cx).into_any_element();
        }
        let shell = self.shell.read(cx);
        let edge_reveal = self.edge_reveal;
        let bottom = self.bottom();
        let tokens = shell.surface_tokens(NAMESPACE, None, window);
        // Glass and frost take the container radius, and the compositor's
        // blur follows it.
        let radius = tokens.radii.container;
        window.set_client_corner_radii(px(radius).into());
        window.set_background_appearance(materials::glass_window_background(&tokens));
        let Palette { fill, ink, rim } = self.palette(&tokens);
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
        // The rim takes the dock's outermost px on each side.
        let mut dock = div()
            .font_features(materials::tabular_numbers())
            .size_full()
            .px(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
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
                .aria_label(name);
            let tile = tooltip::attach(tile, key.clone(), tooltip, cx)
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
                            .bg(materials::to_rgba(tokens.accent_mark)),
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
                        tooltip::attach(button, "dock-apps", "Apps".into(), cx)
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
        div()
            .id("dock")
            .size_full()
            .when(edge_reveal, |dock| Self::watch_pointer(dock, cx))
            .child(materials::rimmed(fill, radius, rim, dock))
            .into_any_element()
    }
}

// region:    --- Tests

/// What the dock in `window` is drawn with, for the scenario tests: its
/// material, its fill, and the ink of its symbols.
#[cfg(test)]
pub(in crate::ui) fn drawn(
    window: gpui_kit::AnyWindowHandle,
    cx: &mut gpui_kit::TestAppContext,
) -> core::result::Result<(MaterialType, gpui_kit::Rgba, gpui_kit::Rgba), Box<dyn std::error::Error>>
{
    let dock = window.downcast::<Dock>().ok_or("Should be the dock")?;
    Ok(dock.update(cx, |dock, _, cx| {
        let tokens = dock.shell.read(cx).tokens().clone();
        let palette = dock.palette(&tokens);
        (dock.material(), palette.fill, palette.ink)
    })?)
}

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_ui_dock_hover_requires_edge_dwell_and_hides_after_leave() -> Result<()> {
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
    fn test_ui_dock_running_dot_stands_out_at_three_to_one_on_its_tile() -> Result<()> {
        // -- Setup & Fixtures
        // The dot is drawn on a tile, a utility control, on the dock's
        // utility glass. Over a backdrop the shell cannot know, the accent
        // does not stand out on that thin glass, so the dot takes the
        // darkest ink. Over white it keeps the accent.
        let white = crate::theme::Backdrop::solid(crate::theme::Color::white());
        let unknown = Tokens::default();
        let over_white = unknown.over(white);

        // -- Exec & Check
        assert_eq!(unknown.accent_mark, unknown.colors.ink);
        assert_eq!(over_white.accent_mark, over_white.accent);
        for (tokens, backdrop) in [
            (
                &unknown,
                [crate::theme::Color::black(), crate::theme::Color::white()],
            ),
            (&over_white, [crate::theme::Color::white(); 2]),
        ] {
            let glass = tokens.utility.background;
            for behind in backdrop {
                let dock = glass.over(behind);
                for state in [ControlState::Resting, ControlState::Hovered] {
                    let tile = state.fill(glass, tokens.accent).over(dock);
                    let ratio = tokens.accent_mark.contrast_ratio(tile);
                    assert!(
                        ratio >= crate::theme::MIN_MARK_CONTRAST,
                        "{state:?} over {behind:?}: {ratio:.2}"
                    );
                }
            }
        }

        Ok(())
    }

    #[test]
    fn test_ui_dock_surface_remaps_to_edge_when_pointer_misses_dock() -> Result<()> {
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
