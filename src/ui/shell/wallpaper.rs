//! The wallpaper: applying one, the slideshow, and the background surface of each output.

use gpui_kit::{
    Bounds, Context, WindowBackgroundAppearance, WindowBounds, WindowOptions, layer_shell,
    prelude::*, px, size,
};
use log::{error, warn};

use crate::ui::background::BackgroundSurface;
use crate::ui::shell::{ShellApp, WallpaperOutput, display_for_output};

impl ShellApp {
    /// Apply a static wallpaper image path (internal, no user flag).
    pub fn apply_wallpaper_static(&mut self, path: String) -> u64 {
        self.wallpaper_runtime.apply_static(path)
    }

    pub(super) fn sync_wallpaper_accent(&mut self) {
        let accent = self
            .background_image
            .as_ref()
            .and_then(|image| image.accent)
            .filter(|_| self.shell_config.appearance.wallpaper_accent);
        self.tokens.set_wallpaper_accent(accent);
        if let Some(session) = self.availability.command_session()
            && (accent.is_some() || self.wallpaper_border_queued)
        {
            match self.session.set_wallpaper_border(session, accent) {
                Ok(()) => self.wallpaper_border_queued = true,
                Err(error) => self.failure_history.record(
                    "Apply wallpaper border",
                    crate::Error::custom_from_err(error),
                ),
            };
        }
    }

    /// Apply a static wallpaper image path with an explicit fit.
    pub fn apply_wallpaper_static_user_with(
        &mut self,
        path: String,
        fit: crate::services::wallpaper::WallpaperFit,
    ) -> u64 {
        let generation = self.wallpaper_runtime.apply_static_with(path, fit);
        self.wallpaper_user_apply_generation = Some(generation);
        generation
    }

    /// Apply slideshow settings (internal, no user flag).
    pub fn apply_wallpaper_slideshow(
        &mut self,
        folder: String,
        interval: u64,
    ) -> crate::Result<u64> {
        self.wallpaper_runtime.apply_slideshow(folder, interval)
    }

    /// Apply slideshow settings with an explicit fit and shuffle.
    pub fn apply_wallpaper_slideshow_user_with(
        &mut self,
        folder: String,
        interval: u64,
        fit: crate::services::wallpaper::WallpaperFit,
        shuffle: bool,
    ) -> crate::Result<u64> {
        match self
            .wallpaper_runtime
            .apply_slideshow_with(folder, interval, fit, shuffle)
        {
            Ok(generation) => {
                self.wallpaper_user_apply_generation = Some(generation);
                Ok(generation)
            }
            Err(error) => {
                self.failure_history
                    .record("Apply wallpaper slideshow", &error);
                Err(error)
            }
        }
    }

    /// Whether the active slideshow is paused.
    pub fn wallpaper_slideshow_paused(&self) -> bool {
        self.wallpaper_runtime.slideshow_paused
    }

    /// Toggle the active slideshow between paused and running.
    pub fn toggle_wallpaper_slideshow_pause(&mut self) -> bool {
        self.wallpaper_runtime.toggle_slideshow_pause()
    }

    /// Poll wallpaper worker results and persist on success.
    /// Returns the result if one was available.
    pub fn poll_wallpaper_results(
        &mut self,
    ) -> Option<crate::services::wallpaper_runtime::ApplyResult> {
        if let Some(result) = self.wallpaper_runtime.poll_results() {
            if let crate::services::wallpaper_runtime::ApplyResult::Failure(msg) = &result {
                warn!("wallpaper apply failed: {msg}");
            }
            Some(result)
        } else {
            None
        }
    }

    /// Show a successful wallpaper result on every background surface.
    ///
    /// A failed result keeps the shown wallpaper and reports the error. The
    /// method returns the generation and settings to save when the result
    /// answers the latest user apply.
    pub(in crate::ui) fn show_wallpaper_result(
        &mut self,
        result: crate::services::wallpaper_runtime::ApplyResult,
        cx: &mut Context<Self>,
    ) -> Option<(u64, crate::services::wallpaper::WallpaperSettings)> {
        match result {
            crate::services::wallpaper_runtime::ApplyResult::Success { wallpaper, .. } => {
                let previous = self.background_image.replace(wallpaper);
                self.sync_wallpaper_accent();
                self.sync_backdrop_wallpaper(cx);
                self.reconcile_background_surfaces(cx);
                if let Some(previous) = previous {
                    cx.drop_image(previous.render_image, None);
                }
                cx.notify();

                let generation = self.wallpaper_runtime.generation;
                (self.wallpaper_user_apply_generation == Some(generation))
                    .then(|| (generation, self.wallpaper_runtime.settings().clone()))
            }
            crate::services::wallpaper_runtime::ApplyResult::Failure(msg) => {
                warn!("wallpaper apply failed: {msg}");
                self.failure_history.record("Apply wallpaper", msg.clone());
                if let Some(entity) = &self.settings_entity {
                    let msg = format!("Error: {msg}");
                    entity.update(cx, |panel, cx| {
                        panel.pending = false;
                        panel.status = Some(msg);
                        cx.notify();
                    });
                }
                None
            }
        }
    }

    /// Whether the wallpaper slideshow is active.
    pub fn wallpaper_slideshow_active(&self) -> bool {
        self.wallpaper_runtime.slideshow_active
    }

    /// Reconcile background wallpaper surfaces with the current output routes.
    /// Creates a Background layer-shell window per routed output and closes
    /// surfaces for removed outputs.
    pub(super) fn reconcile_background_surfaces(&mut self, cx: &mut Context<Self>) {
        let displays = cx.displays();
        let available_outputs: std::collections::BTreeMap<String, WallpaperOutput> = self
            .output_router
            .outputs()
            .filter_map(|route| {
                let display = display_for_output(&displays, route.name())?;
                let width = route.logical_width()?;
                let height = route.logical_height()?;
                Some((
                    route.name().to_owned(),
                    WallpaperOutput {
                        display_id: display.id(),
                        bounds: Bounds::new(
                            display.bounds().origin,
                            size(px(width.round()), px(height.round())),
                        ),
                    },
                ))
            })
            .collect();

        let shared_render_image = self
            .background_image
            .as_ref()
            .map(|image| image.render_image.clone());
        let image_size = self
            .background_image
            .as_ref()
            .map(|image| (image.width, image.height));
        let fit = self.wallpaper_runtime.settings().fit;

        // Recreate a surface only if its output or logical geometry changed.
        let removed: Vec<String> = self
            .background_surfaces
            .iter()
            .filter(|(name, (_, _, target))| available_outputs.get(*name) != Some(target))
            .map(|(name, _)| name.clone())
            .collect();
        for name in removed {
            if let Some((handle, _entity, _display_id)) = self.background_surfaces.remove(&name) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }

        // Update existing surfaces with the shared image and fit.
        for (_handle, entity, _display_id) in self.background_surfaces.values() {
            let img = shared_render_image.clone();
            entity.update(cx, |surface, cx| {
                surface.set_render_image(img, image_size);
                surface.set_fit(fit);
                cx.notify();
            });
        }

        // Open a background surface for each new output.
        for (output_name, target) in &available_outputs {
            if self.background_surfaces.contains_key(output_name) {
                continue;
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(target.bounds)),
                focus: false,
                show: true,
                kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                    namespace: "rshell.wallpaper".to_owned(),
                    layer: layer_shell::Layer::Background,
                    anchor: layer_shell::Anchor::TOP
                        | layer_shell::Anchor::BOTTOM
                        | layer_shell::Anchor::LEFT
                        | layer_shell::Anchor::RIGHT,
                    exclusive_zone: Some(px(-1.0)),
                    exclusive_edge: None,
                    margin: Some((px(0.), px(0.), px(0.), px(0.))),
                    keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                }),
                display_id: Some(target.display_id),
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some("rshell".to_owned()),
                ..Default::default()
            };

            let entity = cx.new(|_| {
                BackgroundSurface::new_from_render_image(
                    shared_render_image.clone(),
                    image_size,
                    fit,
                )
            });
            match cx.open_window(options, |_, _cx| entity.clone()) {
                Ok(handle) => {
                    self.background_surfaces
                        .insert(output_name.clone(), (handle.into(), entity, *target));
                }
                Err(error) => {
                    error!("failed to open background surface: {error:#}");
                }
            }
        }
    }

    pub(super) fn close_background_surfaces(&mut self, cx: &mut Context<Self>) {
        let surfaces = std::mem::take(&mut self.background_surfaces);
        for (handle, _, _) in surfaces.into_values() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }
}
