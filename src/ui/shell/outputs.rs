//! The outputs, and the bar surface on the one that carries it.

use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::{
    App, Bounds, Context, DisplayChanges, DisplayEvent, DisplayId, PlatformDisplay, WindowBounds,
    WindowOptions, layer_shell, px, size,
};
use log::warn;
use uuid::Uuid;

use crate::theme::materials;
use crate::ui::bar;
use crate::ui::shell::{BAR_NAMESPACE, BarTarget, ShellApp, display_for_output, open_bar_surface};

impl ShellApp {
    /// The output names reported by the current compositor snapshot.
    pub fn output_names(&self) -> Vec<String> {
        self.output_router
            .outputs()
            .map(|route| route.name().to_owned())
            .collect()
    }

    /// The output that currently carries the bar, when it is known.
    pub fn current_bar_output(&self) -> Option<String> {
        self.bar_target
            .as_ref()
            .and_then(|target| target.monitor_name.clone())
    }

    /// The window options for the current bar target.
    pub(super) fn bar_window_options(&self, cx: &App) -> Option<(WindowOptions, DisplayId)> {
        let target = self.bar_target.as_ref()?;
        let displays = cx.displays();
        let display = displays
            .iter()
            .find(|display| display.id() == target.display_id)?
            .clone();
        let bounds = display.bounds();
        // A layer surface is measured in logical pixels. The compositor scales
        // it to the output, so the surface must ask for the logical width.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                bounds.origin,
                size(px(target.logical_width), px(bar::BAR_HEIGHT)),
            ))),
            focus: false,
            show: true,
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: BAR_NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Top,
                anchor: layer_shell::Anchor::TOP
                    | layer_shell::Anchor::LEFT
                    | layer_shell::Anchor::RIGHT,
                exclusive_zone: Some(px(bar::BAR_HEIGHT)),
                exclusive_edge: Some(layer_shell::Anchor::TOP),
                margin: Some((px(0.), px(0.), px(0.), px(0.))),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
            }),
            display_id: Some(target.display_id),
            // The compositor blurs what is behind the surface. The bar draws
            // its Meniscus tint on top of that blur. Power saving and the
            // solid fallbacks ask for no blur.
            window_background: materials::glass_window_background(&self.tokens),
            app_id: Some("rshell".to_owned()),
            ..Default::default()
        };
        Some((options, target.display_id))
    }

    /// Close the bar surface.
    fn close_bar_surface(&mut self, cx: &mut Context<Self>) {
        self.close_tooltip(cx);
        self.close_notification_toast(cx);
        self.close_osd(cx);
        self.close_system_menu(cx);
        if let Some(window) = self.bar_window.take()
            && let Err(error) = window.update(cx, |_, window, _| window.remove_window())
        {
            warn!("failed to close the bar surface: {error:#}");
        }
    }

    /// Select the output that should carry the bar.
    fn select_bar_target(&self, displays: &[Rc<dyn PlatformDisplay>]) -> Option<BarTarget> {
        let available: BTreeSet<_> = self
            .output_router
            .outputs()
            .filter(|route| display_for_output(displays, route.name()).is_some())
            .map(|route| route.name().to_owned())
            .collect();

        if let Some(route) = self.output_router.select(
            self.preferred_output.as_deref(),
            self.bar_target
                .as_ref()
                .and_then(|target| target.monitor_name.as_deref()),
            &available,
        ) && let Some(display) = display_for_output(displays, route.name())
        {
            let width = route
                .logical_width()
                .unwrap_or_else(|| f32::from(display.bounds().size.width));
            return Some(BarTarget {
                monitor_name: Some(route.name().to_owned()),
                display_id: display.id(),
                logical_width: width,
            });
        }

        // Before the first compositor snapshot, use a deterministic display.
        // A later snapshot replaces this fallback with a named output.
        let display = displays
            .iter()
            .min_by_key(|display| u64::from(display.id()))?
            .clone();
        Some(BarTarget {
            monitor_name: None,
            display_id: display.id(),
            logical_width: f32::from(display.bounds().size.width),
        })
    }

    /// Get the compositor size for positions in layer-shell coordinates.
    pub(in crate::ui) fn logical_display_size(
        &self,
        display: &dyn PlatformDisplay,
    ) -> gpui_kit::Size<gpui_kit::Pixels> {
        // Wayland's integer buffer scale is not the compositor's output scale.
        let uuid = display.uuid().ok();
        let route = self.output_router.outputs().find(|route| {
            uuid == Some(Uuid::new_v5(&Uuid::NAMESPACE_DNS, route.name().as_bytes()))
        });
        let fallback = display.bounds().size;
        size(
            route
                .and_then(|route| route.logical_width())
                .map_or(fallback.width, px),
            route
                .and_then(|route| route.logical_height())
                .map_or(fallback.height, px),
        )
    }

    /// Move the bar to the selected output when that output changes.
    pub(super) fn sync_bar_output(&mut self, cx: &mut Context<Self>) {
        if self.offline_mode {
            return;
        }
        let displays = cx.displays();
        if displays.is_empty() {
            self.close_bar_surface(cx);
            self.bar_target = None;
            return;
        }

        let Some(target) = self.select_bar_target(&displays) else {
            self.close_bar_surface(cx);
            self.bar_target = None;
            return;
        };

        let same_display = self
            .bar_target
            .as_ref()
            .is_some_and(|current| current.display_id == target.display_id);
        if same_display {
            let old_width = self
                .bar_target
                .as_ref()
                .map(|current| current.logical_width);
            self.bar_target = Some(target.clone());

            if old_width != Some(target.logical_width)
                && let Some(window) = self.bar_window.as_ref()
            {
                // The fallback surface opens before the first snapshot, so its
                // width can differ from the compositor's logical width at
                // fractional scale. Resize the existing surface in place.
                let resized = window
                    .update(cx, |_, window, _| {
                        window.resize(size(px(target.logical_width), px(bar::BAR_HEIGHT)));
                    })
                    .is_ok();
                if resized {
                    return;
                }
                self.close_bar_surface(cx);
            }

            if self.bar_window.is_some() || self.bar_open_pending {
                return;
            }
            self.schedule_bar_open(cx);
            return;
        }

        // A different display needs a new layer surface. Close the old one
        // first so two bars can never reserve space on two outputs.
        self.close_bar_surface(cx);
        self.bar_target = Some(target);
        self.schedule_bar_open(cx);
    }

    /// Schedule one deferred bar open.
    fn schedule_bar_open(&mut self, cx: &mut Context<Self>) {
        if self.bar_open_pending {
            return;
        }
        self.bar_open_pending = true;
        let entity = cx.entity();
        cx.defer(move |cx| open_bar_surface(&entity, cx));
    }

    /// React to an output change.
    pub(super) fn handle_display_event(&mut self, event: DisplayEvent, cx: &mut Context<Self>) {
        match event {
            DisplayEvent::Removed(display_id) => {
                if self
                    .bar_target
                    .as_ref()
                    .is_some_and(|target| target.display_id == display_id)
                {
                    self.close_bar_surface(cx);
                    self.bar_target = None;
                }
                let removed: Vec<String> = self
                    .background_surfaces
                    .iter()
                    .filter(|(_, (_, _, target))| target.display_id == display_id)
                    .map(|(name, _)| name.clone())
                    .collect();
                for name in removed {
                    if let Some((handle, _, _)) = self.background_surfaces.remove(&name) {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                }
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
                self.reconcile_background_surfaces(cx);
            }
            DisplayEvent::Added(_) => {
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
                self.reconcile_background_surfaces(cx);
            }
            DisplayEvent::Changed { changes, .. } if changes.contains(DisplayChanges::BOUNDS) => {
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
                self.reconcile_background_surfaces(cx);
            }
            _ => {}
        }
    }
}
