//! The transient notification card, separate from notification history.

use std::sync::PoisonError;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::{
    Bounds, Context, Entity, IntoElement, Render, Subscription, Window, WindowBounds,
    WindowOptions, div, layer_shell, prelude::*, px, size,
};

use crate::domain::{Notification, WindowId};
use crate::theme::{ControlState, Tokens, materials};
use crate::ui::shell::{DeferredWindowRequest, ShellApp, defer_window_open};
use crate::ui::{bar, emerge, system_menu};

/// The layer-shell namespace of a notification toast.
const NAMESPACE: &str = "rshell-notification-toast";
const TOAST_DURATION: Duration = Duration::from_secs(5);
const TOAST_TOP: f32 = bar::BAR_HEIGHT + 8.;
const TOAST_RIGHT: f32 = 12.;
const TOAST_WIDTH: f32 = 352.;
const TOAST_HEIGHT: f32 = 132.;

/// The lines of the body the card shows.
const BODY_LINES: usize = 2;

pub(in crate::ui) struct Toast {
    notice: Notification,
    until: Instant,
}

impl ShellApp {
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 10")]
    pub(in crate::ui) fn sync_notification_toast(&mut self, revision: u64, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self
            .notification_toast
            .as_ref()
            .is_some_and(|toast| now >= toast.until)
        {
            self.close_notification_toast(cx);
        }
        if revision == self.last_notification_revision {
            return;
        }
        self.last_notification_revision = revision;

        let (arrival, active) = {
            let coordinator = self
                .notification_coordinator
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let state = coordinator.state();
            let arrival = state.latest_arrival().map(|(version, tracked)| {
                (
                    version,
                    tracked
                        .close_reason
                        .is_none()
                        .then(|| tracked.notification.clone()),
                )
            });
            let active = self.notification_toast.as_ref().is_none_or(|toast| {
                state
                    .tracked(toast.notice.id())
                    .is_some_and(|tracked| tracked.close_reason.is_none())
            });
            (arrival, active)
        };
        if !active {
            self.close_notification_toast(cx);
        }
        if let Some((version, notice)) = arrival
            && version != self.last_notification_arrival
        {
            self.last_notification_arrival = version;
            if let Some(notice) = notice
                && self.availability.command_session().is_some()
            {
                self.notification_toast = Some(Toast {
                    notice,
                    until: now + TOAST_DURATION,
                });
                if self.toast_window.is_none() && self.toast_request.is_none() {
                    self.open_notification_toast(cx);
                }
            }
        }
        cx.notify();
    }

    fn open_notification_toast(&mut self, cx: &mut Context<Self>) {
        let request = DeferredWindowRequest::default();
        self.toast_request = Some(request.clone());
        let shell = cx.entity();
        let card = size(px(TOAST_WIDTH), px(TOAST_HEIGHT));
        let display_id = self.bar_target.as_ref().map(|target| target.display_id);
        let display = cx
            .displays()
            .into_iter()
            .find(|display| Some(display.id()) == display_id)
            .or_else(|| cx.primary_display());
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(0.), px(0.)),
                card,
            ))),
            display_id,
            titlebar: None,
            focus: false,
            window_background: materials::glass_window_background(&self.tokens),
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Overlay,
                anchor: layer_shell::Anchor::TOP | layer_shell::Anchor::RIGHT,
                exclusive_zone: Some(px(-1.)),
                margin: Some((px(TOAST_TOP), px(TOAST_RIGHT), px(0.), px(0.))),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        // The card keeps its place under the bar's right end, on a surface
        // with room for its shadow.
        let motion = match display {
            Some(display) => {
                let output = self.logical_display_size(&*display);
                options.display_id = Some(display.id());
                emerge::Emerge::placed(
                    &mut options,
                    &*display,
                    self.display_socket.as_ref(),
                    output,
                    Bounds::new(
                        gpui_kit::point(output.width - px(TOAST_RIGHT) - card.width, px(TOAST_TOP)),
                        card,
                    ),
                    &self.tokens,
                )
            }
            None => emerge::Emerge::settled(),
        };
        self.set_surface_card(NAMESPACE, &motion);
        defer_window_open(
            cx,
            request,
            "notification card",
            options,
            move |_, cx| {
                cx.new(|cx| {
                    let observe = cx.observe(&shell, |_, _, cx| cx.notify());
                    ToastView {
                        shell,
                        motion,
                        _observe: observe,
                    }
                })
            },
            |shell, handle| {
                shell.toast_request = None;
                shell.toast_window = Some(handle);
            },
            |shell| {
                shell.toast_request = None;
                shell.notification_toast = None;
            },
        );
    }

    fn activate_notification_toast(
        &mut self,
        id: &crate::domain::NotificationId,
        cx: &mut Context<Self>,
    ) {
        let Some(toast) = self
            .notification_toast
            .as_ref()
            .filter(|toast| toast.notice.id() == id)
        else {
            return;
        };
        let target = notification_target(
            &toast.notice,
            &self.dock_apps,
            self.state().focused_window(),
        );
        self.close_notification_toast(cx);
        if let Some(target) = target {
            self.request_window(target);
        }
        cx.notify();
    }

    pub(in crate::ui) fn close_notification_toast(&mut self, cx: &mut Context<Self>) {
        self.notification_toast = None;
        if let Some(request) = self.toast_request.take() {
            request.cancel();
        }
        if let Some(window) = self.toast_window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }
}

fn notification_target(
    notice: &Notification,
    apps: &[crate::services::dock::DockApp],
    focused: Option<&WindowId>,
) -> Option<WindowId> {
    let identity = notice
        .desktop_entry()
        .unwrap_or_else(|| notice.app_name())
        .trim();
    let identity = identity.strip_suffix(".desktop").unwrap_or(identity);
    if identity.is_empty() {
        return None;
    }
    let mut matches = apps.iter().filter(|app| {
        app.is_running()
            && (app
                .key
                .trim_end_matches(".desktop")
                .eq_ignore_ascii_case(identity)
                || (notice.desktop_entry().is_none() && app.name.eq_ignore_ascii_case(identity)))
    });
    let app = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    app.preferred_window(focused)
        .map(|window| WindowId::new(window.address.clone()))
}

pub(in crate::ui) struct ToastView {
    shell: Entity<ShellApp>,

    /// Places the card on its surface and draws its frost. A toast has no
    /// control to emerge from, so it is always settled.
    motion: emerge::Emerge,
    _observe: Subscription,
}

impl ToastView {
    /// The card's rectangle on the toast's surface, which is also the
    /// surface's input region.
    #[cfg(test)]
    pub(in crate::ui) fn card(&self) -> Option<Bounds<gpui_kit::Pixels>> {
        self.motion.input_region()
    }
}

impl Render for ToastView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.shell.read(cx).surface_tokens(NAMESPACE, None, window);
        let content = self.content(&tokens, cx);
        self.motion.panel(window, &tokens, content)
    }
}

impl ToastView {
    fn content(&self, tokens: &Tokens, cx: &Context<Self>) -> gpui_kit::Div {
        let shell = self.shell.read(cx);
        let (_, ink, muted) = materials::frost_palette(tokens);
        let card = div()
            .size_full()
            .p_3()
            .flex()
            .items_start()
            .gap_2()
            .text_color(ink)
            .text_size(px(13.))
            .font(materials::ui_font(cx));
        let Some(toast) = shell.notification_toast.as_ref() else {
            return card;
        };
        let notice = &toast.notice;
        let app = notice.app_name().to_owned();
        let summary = notice.summary().to_owned();
        let body = notice.body().to_owned();
        let id = notice.id().clone();
        let close = self.shell.clone();
        card.child(
            div()
                .pt(px(3.))
                .child(system_menu::icon(IconName::Bell, ink)),
        )
        .child(
            div()
                .id("notification-toast-open")
                .size_full()
                .flex()
                .flex_col()
                .gap_1()
                .cursor_pointer()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(muted)
                        .truncate()
                        .child(app),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .truncate()
                        .child(summary),
                )
                // The text system ends a body longer than its two lines in
                // an ellipsis, at a character boundary.
                .when(!body.is_empty(), |card| {
                    card.child(
                        div()
                            .debug_selector(|| "notification-toast-body".to_owned())
                            .line_clamp(BODY_LINES)
                            .text_ellipsis()
                            .child(body),
                    )
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    let shell = view.shell.clone();
                    let id = id.clone();
                    cx.defer(move |cx| {
                        shell.update(cx, |shell, cx| shell.activate_notification_toast(&id, cx))
                    });
                }))
                .flex_1()
                .min_w(px(0.))
                .h_full(),
        )
        .child(
            materials::control("notification-toast-close", tokens, ControlState::Resting)
                .aria_label("Dismiss notification card")
                .on_click(cx.listener(move |_, _, _, cx| {
                    let close = close.clone();
                    cx.defer(move |cx| {
                        close.update(cx, |shell, cx| shell.close_notification_toast(cx))
                    });
                }))
                .child(system_menu::icon(IconName::X, ink)),
        )
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::domain::NotificationId;
    use crate::services::dock::{DockApp, DockWindow};

    #[test]
    fn test_ui_toast_notification_target_uses_desktop_entry_and_prefers_focused_window()
    -> Result<()> {
        // -- Setup & Fixtures
        let notice = Notification::new(NotificationId::new("Editor", 1), "Other", "Saved", "")
            .with_desktop_entry("org.test.Editor.desktop");
        let app = DockApp {
            key: "org.test.Editor".to_owned(),
            name: "Editor".to_owned(),
            desktop_entry: Some("org.test.Editor".to_owned()),
            windows: vec![
                DockWindow {
                    address: "0x1".to_owned(),
                },
                DockWindow {
                    address: "0x2".to_owned(),
                },
            ],
        };
        let focused = WindowId::new("0x2".to_owned());

        // -- Exec
        let target = notification_target(&notice, &[app], Some(&focused));

        // -- Check
        assert_eq!(target, Some(focused));

        Ok(())
    }

    #[test]
    fn test_ui_toast_notification_target_skips_unknown_or_ambiguous_apps() -> Result<()> {
        // -- Setup & Fixtures
        let notice = Notification::new(NotificationId::new("Editor", 1), "Editor", "Saved", "");
        let app = |key: &str| DockApp {
            key: key.to_owned(),
            name: "Editor".to_owned(),
            desktop_entry: None,
            windows: vec![DockWindow {
                address: "0x1".to_owned(),
            }],
        };

        // -- Exec
        let unknown = notification_target(&notice, &[], None);
        let ambiguous = notification_target(&notice, &[app("first"), app("second")], None);

        // -- Check
        assert_eq!(unknown, None);
        assert_eq!(ambiguous, None);

        Ok(())
    }
}

// endregion: --- Tests
