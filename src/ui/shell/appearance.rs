//! The tokens each surface draws with, raised for what is behind it.

use gpui_kit::{Context, Window};

use crate::theme::Tokens;
use crate::ui::shell::{BAR_NAMESPACE, ShellApp};

impl ShellApp {
    /// The tokens before any surface's backdrop is known.
    #[cfg(test)]
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    /// The tokens the layer surface `namespace` draws with, and whether they
    /// are still changing.
    ///
    /// Every translucent surface takes its tokens here, so one rule decides
    /// what each is checked against. While only the wallpaper is behind the
    /// surface, its tints rise only as far as the wallpaper there needs.
    /// Otherwise, and until the compositor has reported the surface, they
    /// rise for the assumed worst case. `output` names the surface's output
    /// when the caller knows it.
    pub fn backdrop_tokens(&self, namespace: &str, output: Option<&str>) -> (Tokens, bool) {
        match self.backdrops.backdrop(namespace, output, &self.tokens) {
            Some((backdrop, moving)) => (self.tokens.over(backdrop), moving),
            None => {
                self.session.refresh_surfaces();
                (self.tokens.clone(), false)
            }
        }
    }

    /// [`ShellApp::backdrop_tokens`] for a surface that is being drawn in
    /// `window`: it asks for another frame while the tokens are changing.
    pub fn surface_tokens(
        &self,
        namespace: &str,
        output: Option<&str>,
        window: &mut Window,
    ) -> Tokens {
        let (tokens, moving) = self.backdrop_tokens(namespace, output);
        if moving {
            window.request_animation_frame();
        }
        tokens
    }

    /// The tokens the bar draws with on its output.
    pub fn bar_tokens(&self, window: &mut Window) -> Tokens {
        self.surface_tokens(BAR_NAMESPACE, self.bar_output(), window)
    }

    /// The tokens the bar is moving to, for reporting what it draws.
    pub fn bar_backdrop_tokens(&self) -> Tokens {
        self.backdrop_tokens(BAR_NAMESPACE, self.bar_output()).0
    }

    /// The name of the output that carries the bar, when it is known.
    fn bar_output(&self) -> Option<&str> {
        self.bar_target.as_ref()?.monitor_name.as_deref()
    }

    /// Finish a change to the backdrops: poll the compositor's layout only
    /// while a window that moves could change a tint, measure the wallpaper
    /// regions they asked for on the background executor, and draw every
    /// surface again if a backdrop `changed`.
    pub(super) fn backdrops_updated(&mut self, changed: bool, cx: &mut Context<Self>) {
        self.session
            .poll_surfaces(self.backdrops.window_can_change_tint());
        for (generation, wallpaper, region) in self.backdrops.take_queued() {
            let measuring = cx
                .background_executor()
                .spawn(async move { (generation, region, wallpaper.backdrop(region)) });
            cx.spawn(async move |weak, cx| {
                let measured = measuring.await;
                let _ = weak.update(cx, |shell, cx| {
                    let changed = shell.backdrops.set_measured(measured, &shell.tokens);
                    shell.backdrops_updated(changed, cx);
                });
            })
            .detach();
        }
        if changed {
            cx.notify();
            cx.refresh_windows();
        }
    }

    /// Tell the backdrops which wallpaper is shown and how it is fitted.
    pub(super) fn sync_backdrop_wallpaper(&mut self, cx: &mut Context<Self>) {
        let fit = self.wallpaper_runtime.settings().fit;
        let changed =
            self.backdrops
                .set_wallpaper(self.background_image.as_ref(), fit, &self.tokens);
        self.backdrops_updated(changed, cx);
    }
}
