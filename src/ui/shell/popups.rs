//! The popups: how one closes, its click target, and where a frost overlay sits and moves.

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, DisplayId, WindowBackgroundAppearance, WindowOptions,
    layer_shell, px, size,
};
use log::warn;

use crate::theme::materials;
use crate::ui::clipboard::ClipboardHistoryWindow;
use crate::ui::overview::OverviewPanel;
use crate::ui::shell::ShellApp;
use crate::ui::{bar, emerge};

impl ShellApp {
    pub(in crate::ui) fn dismiss_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.system_menu_window == Some(popup) {
            self.close_system_menu(cx);
        } else if self.clipboard_window == Some(popup) {
            self.close_clipboard_history(cx);
        } else if self.launcher_window == Some(popup) {
            self.close_launcher(cx);
        } else if self.overview_panel == Some(popup) {
            self.hide_overview(cx);
        } else if self.workspace_drag.window() == Some(popup) {
            self.close_workspace_drag(cx);
        }
    }

    pub(in crate::ui) fn observe_popup_closes(cx: &mut Context<Self>) {
        // An output can disappear while a popup is open. Release its backdrop
        // and clear the handle so the next request can open the popup again.
        let weak = cx.weak_entity();
        cx.on_window_closed(move |cx, id| {
            let weak = weak.clone();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |shell, cx| {
                    let popup = [
                        shell.system_menu_window,
                        shell.launcher_window,
                        shell.clipboard_window,
                        shell.overview_panel,
                        shell.workspace_drag.window(),
                    ]
                    .into_iter()
                    .flatten()
                    .find(|popup| popup.window_id() == id);
                    if shell
                        .toast_window
                        .is_some_and(|window| window.window_id() == id)
                    {
                        shell.close_notification_toast(cx);
                    }
                    if let Some(popup) = popup {
                        shell.dismiss_popup(popup, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(in crate::ui) fn retract_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.launcher_window == Some(popup) {
            self.retract_launcher(false, cx);
        } else if self.system_menu_window == Some(popup) {
            self.retract_system_menu(false, cx);
        } else {
            let timing = emerge::Timing::new(&self.tokens);
            let retracting = if self.clipboard_window == Some(popup) {
                emerge::retract::<ClipboardHistoryWindow>(Some(popup), false, timing, cx)
            } else if self.overview_panel == Some(popup) {
                emerge::retract::<OverviewPanel>(Some(popup), false, timing, cx)
            } else {
                false
            };
            if !retracting {
                self.dismiss_popup(popup, cx);
            }
        }
    }

    pub(super) fn watch_outside_click(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        let Some(display) = self.display_socket.clone() else {
            return;
        };
        match crate::services::popup_backdrop::PopupBackdrop::start(display) {
            Ok((backdrop, events)) => {
                self.popup_backdrops.insert(popup, backdrop);
                cx.spawn(async move |weak, cx| {
                    while events.recv().await.is_ok() {
                        if weak
                            .update(cx, |shell, cx| shell.outside_click(popup, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => warn!("failed to start popup backdrop: {error:#}"),
        }
    }

    /// Retract `popup` for a press on its click target. A press that was on
    /// its way when the popup's chooser opened changes nothing.
    pub(in crate::ui) fn outside_click(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.chooser_host != Some(popup) {
            self.retract_popup(popup, cx);
        }
    }

    /// Record whether the Settings page of the system menu has a folder
    /// chooser open.
    ///
    /// The chooser is an ordinary window, which lies under the menu's click
    /// target. So the target lets presses through while the chooser is open:
    /// a click on the chooser reaches it, and the menu stays open for the
    /// answer. The target takes presses again when the chooser is gone.
    pub(in crate::ui) fn set_chooser_open(&mut self, open: bool) {
        let Some(menu) = self.system_menu_window else {
            return;
        };
        self.chooser_host = open.then_some(menu);
        if let Some(target) = self.popup_backdrops.get(&menu) {
            target.set_catching(!open);
        }
    }

    pub(in crate::ui) fn remove_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        self.popup_backdrops.remove(&popup);
        if self.chooser_host == Some(popup) {
            self.chooser_host = None;
        }
        let _ = popup.update(cx, |_, window, _| window.remove_window());
    }

    fn configure_frost_overlay(
        &self,
        options: &mut WindowOptions,
        namespace: &str,
        display_id: Option<DisplayId>,
        from_bar: bool,
    ) {
        options.display_id = display_id;
        options.titlebar = None;
        options.window_background = materials::glass_window_background(&self.tokens);
        let (anchor, margin) = if from_bar {
            (
                layer_shell::Anchor::TOP | layer_shell::Anchor::RIGHT,
                Some((px(8.), px(12.), px(0.), px(0.))),
            )
        } else {
            (layer_shell::Anchor::empty(), None)
        };
        options.kind = gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
            namespace: namespace.to_owned(),
            layer: layer_shell::Layer::Overlay,
            anchor,
            exclusive_zone: None,
            exclusive_edge: None,
            margin,
            keyboard_interactivity: layer_shell::KeyboardInteractivity::Exclusive,
        });
    }

    /// Place a frost panel's layer surface and return the motion it opens
    /// with. From a control, the panel emerges from `anchor`. Without one, a
    /// `right_aligned` panel opens under the bar's right end.
    pub(in crate::ui) fn overlay_motion(
        &mut self,
        options: &mut WindowOptions,
        namespace: &str,
        display_id: Option<DisplayId>,
        right_aligned: bool,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &App,
    ) -> emerge::Emerge {
        if self.availability.command_session().is_none() {
            return emerge::Emerge::settled();
        }
        self.configure_frost_overlay(options, namespace, display_id, right_aligned);
        options.window_background = WindowBackgroundAppearance::Transparent;
        let display = cx
            .displays()
            .into_iter()
            .find(|display| Some(display.id()) == display_id);
        let motion = match (anchor, display, options.window_bounds) {
            (Some(anchor), _, _) => anchor.place(options, &self.tokens),
            (None, Some(display), Some(bounds)) if right_aligned => {
                let output = self.logical_display_size(&*display);
                let desired = bounds.get_bounds().size;
                let top = px(bar::BAR_HEIGHT + 8.);
                let panel = size(
                    desired.width.min((output.width - px(24.)).max(px(1.))),
                    desired
                        .height
                        .min((output.height - top - px(12.)).max(px(1.))),
                );
                let card = Bounds::new(
                    gpui_kit::point(output.width - px(12.) - panel.width, top),
                    panel,
                );
                emerge::Emerge::placed(
                    options,
                    &*display,
                    self.display_socket.as_ref(),
                    output,
                    card,
                    &self.tokens,
                )
                .with_opening()
            }
            _ => emerge::Emerge::new(None),
        };
        self.set_surface_card(namespace, &motion);
        motion
    }

    pub(super) fn centered_overlay_motion(
        &mut self,
        options: &mut WindowOptions,
        namespace: &str,
        display_id: Option<DisplayId>,
        cx: &App,
    ) -> emerge::Emerge {
        if self.availability.command_session().is_none() {
            return emerge::Emerge::settled();
        }
        let Some(display) = cx
            .displays()
            .into_iter()
            .find(|display| Some(display.id()) == display_id)
        else {
            return self.overlay_motion(options, namespace, display_id, false, None, cx);
        };
        self.configure_frost_overlay(options, namespace, display_id, false);
        let motion = emerge::Emerge::centered(
            options,
            &*display,
            self.display_socket.as_ref(),
            self.logical_display_size(&*display),
            &self.tokens,
        );
        self.set_surface_card(namespace, &motion);
        motion
    }

    /// Tell the backdrops where the card of the surface `namespace` sits on
    /// it, so its tint is checked against what is behind the card and not
    /// against what is behind the room for its shadow.
    pub(in crate::ui) fn set_surface_card(&mut self, namespace: &str, motion: &emerge::Emerge) {
        let margin = motion.margin();
        self.backdrops.set_card_inset(
            namespace,
            [margin.top, margin.right, margin.bottom, margin.left]
                .map(|side| f32::from(side).round() as i32),
        );
    }
}
