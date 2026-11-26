//! The bar's clock and quick controls.

use super::*;
use gpui_kit::assets::IconName;
use gpui_kit::{ScrollDelta, ScrollEvent, Svg};

pub(crate) fn icon(name: IconName, ink: gpui_kit::Rgba) -> Svg {
    gpui_kit::svg()
        .path(name.path())
        .size(px(15.))
        .text_color(ink)
}

pub(crate) fn battery_indicator(
    id: &'static str,
    battery: &crate::services::device_state::BatteryState,
    ink: gpui_kit::Rgba,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let symbol = match (battery.charging, battery.percentage) {
        (true, _) => IconName::BatteryCharging,
        (false, 0..=25) => IconName::BatteryLow,
        (false, 26..=70) => IconName::BatteryMedium,
        (false, _) => IconName::BatteryFull,
    };
    let label = if battery.charging {
        format!("Battery {}% · Charging", battery.percentage)
    } else {
        format!("Battery {}%", battery.percentage)
    };
    div()
        .id(id)
        .group(id)
        .h(px(28.))
        .px_1()
        .flex()
        .items_center()
        .gap_1()
        .aria_label(label)
        .child(icon(symbol, ink))
        .child(
            div()
                .text_size(px(12.))
                .text_color(ink)
                .opacity(0.)
                .group_hover(id, |style| style.opacity(1.))
                .child(format!("{}%", battery.percentage)),
        )
}

#[derive(Clone, Copy)]
enum Control {
    Volume,
    Brightness,
}

impl Control {
    fn label(self) -> &'static str {
        match self {
            Self::Volume => "Volume",
            Self::Brightness => "Brightness",
        }
    }

    fn enabled(self, shell: &ShellApp) -> bool {
        match self {
            Self::Volume => shell.shell_config.shell.show_volume,
            Self::Brightness => shell.shell_config.shell.show_brightness,
        }
    }

    fn reading(self, shell: &ShellApp) -> (IconName, Option<u8>, bool) {
        match self {
            Self::Volume => match shell.device_state().volumes().next() {
                Some(volume) if volume.is_muted() => (IconName::VolumeX, Some(volume.volume), true),
                volume => (IconName::Volume2, volume.map(|value| value.volume), false),
            },
            Self::Brightness => (IconName::Sun, shell.brightness_level(), false),
        }
    }

    fn adjust(self, shell: &mut ShellApp, steps: i8) {
        if !self.enabled(shell) || self.reading(shell).1.is_none() || steps == 0 {
            return;
        }
        match self {
            Self::Volume => shell.adjust_volume(5 * steps),
            Self::Brightness => shell.adjust_brightness(10 * steps),
        }
    }
}

#[derive(Default)]
pub(super) struct SystemScroll {
    volume: ScrollSteps,
    brightness: ScrollSteps,
}

#[derive(Default)]
struct ScrollSteps {
    pixels: f32,
    last: Option<std::time::Instant>,
}

impl ScrollSteps {
    fn push(&mut self, delta: ScrollDelta, now: std::time::Instant) -> i8 {
        const PIXELS_PER_STEP: f32 = 24.;
        let (x, y, precise) = match delta {
            ScrollDelta::Lines(point) => (point.x, point.y, false),
            ScrollDelta::Pixels(point) => (f32::from(point.x), f32::from(point.y), true),
        };
        if !y.is_finite() || y.abs() <= x.abs() {
            return 0;
        }
        if !precise {
            *self = Self::default();
            return y.signum() as i8;
        }
        if self
            .last
            .is_none_or(|last| now.duration_since(last) > Duration::from_millis(200))
            || (self.pixels != 0. && self.pixels.signum() != y.signum())
        {
            self.pixels = 0.;
        }
        self.last = Some(now);
        self.pixels += y.clamp(-72., 72.);
        let steps = (self.pixels / PIXELS_PER_STEP).trunc();
        self.pixels -= steps * PIXELS_PER_STEP;
        steps as i8
    }
}

impl ShellApp {
    fn scroll_system_control(&mut self, control: Control, event: &ScrollEvent) {
        let scroll = match control {
            Control::Volume => &mut self.system_scroll.volume,
            Control::Brightness => &mut self.system_scroll.brightness,
        };
        let steps = scroll.push(event.delta, std::time::Instant::now());
        control.adjust(self, steps);
    }

    pub(super) fn toggle_system_menu(
        &mut self,
        origin: Option<gpui_kit::Point<gpui_kit::Pixels>>,
        cx: &mut Context<Self>,
    ) {
        if self.system_menu_window.is_some() || self.system_menu_request.is_some() {
            if origin.is_some() {
                self.retract_system_menu(true, cx);
            } else {
                self.close_system_menu(cx);
            }
            return;
        }
        self.show_system_menu(false, origin, cx);
    }

    pub(super) fn open_notification_history(&mut self, cx: &mut Context<Self>) {
        self.close_system_menu(cx);
        self.show_system_menu(true, None, cx);
    }

    fn show_system_menu(
        &mut self,
        notifications: bool,
        origin: Option<gpui_kit::Point<gpui_kit::Pixels>>,
        cx: &mut Context<Self>,
    ) {
        self.close_notification_toast(cx);
        self.close_clipboard_history(cx);
        self.close_launcher(cx);
        if self.overview_visible() || self.overview_window_request.is_some() {
            self.hide_overview(cx);
        }

        let request = DeferredWindowRequest::new();
        self.system_menu_request = Some(request.clone());
        let shell = cx.entity();
        let show_keyboard = self.shell_config.shell.show_keyboard_layout;
        let show_battery = self.shell_config.shell.show_battery;
        let height = 124_f32
            + 66.
                * [Control::Volume, Control::Brightness]
                    .into_iter()
                    .filter(|control| control.enabled(self))
                    .count() as f32
            + if show_keyboard || show_battery {
                48.
            } else {
                0.
            };
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(0.), px(0.)),
                size(px(352.), px(height.max(306.))),
            ))),
            focus: true,
            ..Default::default()
        };
        if self.availability.command_session().is_some() {
            self.configure_frost_overlay(
                &mut options,
                "rshell-system-menu",
                self.bar_target.as_ref().map(|target| target.display_id),
                true,
            );
            options.window_background = WindowBackgroundAppearance::Transparent;
        }
        defer_window_open(
            cx,
            request,
            "system menu",
            options,
            move |window, cx| {
                cx.new(|cx| SystemMenu::new(shell, notifications, origin, window, cx))
            },
            |shell, handle| {
                shell.system_menu_request = None;
                shell.system_menu_window = Some(handle);
            },
            |shell| {
                shell.system_menu_request = None;
                shell.osd.set("Failed to open the system menu");
            },
        );
    }

    pub(super) fn retract_system_menu(&mut self, toggle: bool, cx: &mut Context<Self>) {
        let reduced = self.tokens.preferences.reduced_motion;
        if let Some(window) = self
            .system_menu_window
            .and_then(|window| window.downcast::<SystemMenu>())
            && window
                .update(cx, |view, _, cx| {
                    if toggle {
                        view.motion.toggle_retraction(reduced);
                    } else {
                        view.motion.retract(reduced);
                    }
                    cx.notify();
                })
                .is_ok()
        {
            return;
        }
        self.close_system_menu(cx);
    }

    pub(super) fn close_system_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.system_menu_request.take() {
            request.cancel();
        }
        if let Some(window) = self.system_menu_window.take() {
            self.remove_popup(window, cx);
        }
        cx.notify();
    }
}

pub(crate) fn render_trigger(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let tokens = shell.tokens();
    let (ink, _) = materials::bar_inks(tokens);
    let open = shell.system_menu_window.is_some();
    let state = if open {
        ControlState::Focused
    } else {
        ControlState::Resting
    };
    let toggle = cx.listener(|shell, event, window, cx| {
        let origin = emerge::trigger_origin(event, window, 352., true);
        shell.toggle_system_menu(Some(origin), cx);
    });
    let indicators = [Control::Volume, Control::Brightness]
        .into_iter()
        .filter(|control| control.enabled(shell))
        .map(|control| {
            let (symbol, value, muted) = control.reading(shell);
            let label = match (value, muted) {
                (_, true) => "Muted".to_owned(),
                (Some(value), false) => format!("{value}%"),
                (None, false) => "Unavailable".to_owned(),
            };
            div()
                .id(control.label())
                .h_full()
                .flex()
                .items_center()
                .gap_1()
                .aria_label(format!("{}: {label}", control.label()))
                .on_scroll(cx.listener(move |shell, event: &ScrollEvent, _, _| {
                    shell.scroll_system_control(control, event);
                }))
                .child(icon(symbol, ink))
                .children(value.filter(|_| !muted).map(|value| format!("{value}%")))
        })
        .collect::<Vec<_>>();
    let date = top_bar::current_date(shell.shell_config.shell.date_display);
    materials::control("system-menu", tokens, state)
        .gap_2()
        .aria_label("System menu")
        .on_click(toggle)
        .children(indicators)
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .font_family(
                    gpui_kit::component::Theme::global(cx)
                        .mono_font_family
                        .clone(),
                )
                .child(shell.time().to_owned())
                .children(date),
        )
}

struct SystemMenu {
    shell: Entity<ShellApp>,
    focus: FocusHandle,
    showing_notifications: bool,
    motion: emerge::Emerge,
    _observe_shell: Subscription,
}

impl SystemMenu {
    fn new(
        shell: Entity<ShellApp>,
        notifications: bool,
        origin: Option<gpui_kit::Point<gpui_kit::Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let observe_shell = cx.observe(&shell, |_, _, cx| cx.notify());
        Self {
            shell,
            focus,
            showing_notifications: notifications,
            motion: emerge::Emerge::new(origin),
            _observe_shell: observe_shell,
        }
    }

    fn close(&self, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        cx.defer(move |cx| shell.update(cx, |shell, cx| shell.retract_system_menu(false, cx)));
    }

    fn notifications(&self, tokens: &Tokens, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shell = self.shell.read(cx);
        let (_, _, secondary) = materials::frost_palette(tokens);
        let count = shell.notification_unread_count();
        let coord = shell.notification_coordinator.lock().unwrap();
        let entries: Vec<_> = coord
            .state()
            .tracked_notifications()
            .map(|tracked| {
                let notice = &tracked.notification;
                (
                    notice.id().clone(),
                    notice.app_name().to_owned(),
                    notice.summary().to_owned(),
                    notice.body().to_owned(),
                )
            })
            .collect();
        drop(coord);

        let mut list = div()
            .id("notifications-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2();
        if entries.is_empty() {
            list = list.child(div().p_3().text_color(secondary).child("No notifications"));
        }
        for (id, app, summary, body) in entries {
            let serial = id.serial();
            let shell = self.shell.clone();
            let dismiss = cx.listener(move |_, _, _, cx| {
                shell.update(cx, |shell, _| {
                    shell
                        .notification_coordinator
                        .lock()
                        .unwrap()
                        .state_mut()
                        .close(
                            &id,
                            crate::services::notification_state::CloseReason::DismissedByUser,
                        );
                });
                cx.notify();
            });
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded(px(materials::radius(MaterialType::Utility, tokens)))
                    .bg(materials::resolve_style(
                        ControlState::Resting,
                        MaterialType::Utility,
                        tokens,
                    )
                    .0)
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(div().text_color(secondary).text_size(px(12.)).child(app))
                            .child(
                                materials::control(
                                    ("dismiss", serial),
                                    tokens,
                                    ControlState::Resting,
                                )
                                .on_click(dismiss)
                                .child("Dismiss"),
                            ),
                    )
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(summary),
                    )
                    .when(!body.is_empty(), |row| {
                        row.child(div().text_size(px(13.)).child(body))
                    }),
            );
        }
        let shell = self.shell.clone();
        let mark_read = cx.listener(move |_, _, _, cx| {
            shell.update(cx, |shell, _| {
                shell
                    .notification_coordinator
                    .lock()
                    .unwrap()
                    .state_mut()
                    .mark_all_read();
            });
            cx.notify();
        });
        div()
            .min_h(px(0.))
            .flex_1()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(secondary).child(format!("{count} unread")))
                    .children((count > 0).then(|| {
                        materials::control("mark-all-read", tokens, ControlState::Resting)
                            .on_click(mark_read)
                            .child("Mark all read")
                    })),
            )
            .child(list)
    }

    fn system_status(&self, tokens: &Tokens, cx: &mut Context<Self>) -> Option<gpui_kit::Div> {
        let shell = self.shell.read(cx);
        let config = &shell.shell_config.shell;
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let battery = shell
            .device_state()
            .battery()
            .filter(|_| config.show_battery)
            .cloned();
        let layout = config
            .show_keyboard_layout
            .then(|| shell.keyboard_layout().unwrap_or("Unavailable").to_owned());
        if layout.is_none() && battery.is_none() {
            return None;
        }
        let app = self.shell.clone();
        Some(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .children(
                    battery
                        .as_ref()
                        .map(|battery| battery_indicator("menu-battery", battery, secondary)),
                )
                .children(layout.map(|layout| {
                    materials::control("system-keyboard-layout", tokens, ControlState::Resting)
                        .gap_1()
                        .aria_label(format!("Switch keyboard layout, current layout {layout}"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            app.update(cx, |shell, cx| {
                                shell.next_keyboard_layout();
                                cx.notify();
                            })
                        }))
                        .child(icon(IconName::Keyboard, ink))
                        .child(layout)
                })),
        )
    }

    fn row(
        &self,
        control: Control,
        tokens: &Tokens,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let (symbol, value, muted) = control.reading(self.shell.read(cx));
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let label = match (value, muted) {
            (_, true) => "Muted".to_owned(),
            (Some(value), false) => format!("{value}%"),
            (None, false) => "Unavailable".to_owned(),
        };
        let accessible_label = match control {
            Control::Brightness => self.shell.read(cx).brightness_error(),
            Control::Volume => None,
        }
        .map_or_else(
            || format!("{}: {label}", control.label()),
            |error| format!("{}: {label}. {error}", control.label()),
        );
        let button = |direction: i8, symbol, word, cx: &mut Context<Self>| {
            let shell = self.shell.clone();
            materials::control(
                format!("{}-{word}", control.label()),
                tokens,
                ControlState::Resting,
            )
            .aria_label(format!("{word} {}", control.label().to_lowercase()))
            .on_click(cx.listener(move |_, _, _, cx| {
                shell.update(cx, |shell, _| control.adjust(shell, direction));
            }))
            .child(icon(symbol, ink))
        };
        let buttons = value.map(|_| {
            [
                button(-1, IconName::Minus, "Decrease", cx),
                button(1, IconName::Plus, "Increase", cx),
            ]
        });
        let shell = self.shell.clone();
        div()
            .id(control.label())
            .aria_label(accessible_label)
            .p_2()
            .rounded(px(materials::radius(MaterialType::Utility, tokens)))
            .bg(materials::resolve_style(ControlState::Resting, MaterialType::Utility, tokens).0)
            .on_scroll(cx.listener(move |_, event: &ScrollEvent, _, cx| {
                shell.update(cx, |shell, _| shell.scroll_system_control(control, event));
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(symbol, ink))
                    .child(div().flex_1().child(control.label()))
                    .child(div().text_color(secondary).child(label))
                    .children(buttons.into_iter().flatten()),
            )
            .child(
                div()
                    .mt_2()
                    .h(px(4.))
                    .w_full()
                    .rounded_full()
                    .bg(gpui_kit::rgba(0x00000020))
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .w(gpui_kit::relative(
                                f32::from(value.filter(|_| !muted).unwrap_or(0)) / 100.,
                            ))
                            .bg(materials::focus_color(tokens)),
                    ),
            )
    }
}

impl Render for SystemMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = self.shell.read(cx);
        let tokens = shell.tokens().clone();
        let time = shell.time().to_owned();
        let unread = shell.notification_unread_count();
        if self
            .motion
            .take_finished_retraction(tokens.preferences.reduced_motion)
        {
            let handle = window.window_handle();
            let shell = self.shell.clone();
            cx.defer(move |cx| {
                shell.update(cx, |shell, cx| {
                    if shell.system_menu_window == Some(handle) {
                        shell.close_system_menu(cx);
                    }
                })
            });
        }
        let (tint, ink, secondary) = materials::frost_palette(&tokens);
        let showing_notifications = self.showing_notifications;
        let controls = [Control::Volume, Control::Brightness]
            .into_iter()
            .filter(|control| control.enabled(self.shell.read(cx)))
            .collect::<Vec<_>>();
        let content = div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
            .bg(tint)
            .text_color(ink)
            .text_size(px(13.))
            .rounded(px(materials::radius(MaterialType::Frost, &tokens)))
            .border_1()
            .border_color(materials::bar_edge(&tokens))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &gpui_kit::KeyDownEvent, _, cx| {
                if event.keystroke.key.eq_ignore_ascii_case("escape") {
                    view.close(cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(icon(
                        if showing_notifications {
                            IconName::Bell
                        } else {
                            IconName::Clock
                        },
                        ink,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(if showing_notifications { 17. } else { 22. }))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(if showing_notifications {
                                "Notifications".to_owned()
                            } else {
                                time
                            }),
                    )
                    .child(
                        materials::control(
                            "toggle-system-notifications",
                            &tokens,
                            ControlState::Resting,
                        )
                        .gap_1()
                        .aria_label(if showing_notifications {
                            "Back to system controls".to_owned()
                        } else {
                            format!("Notifications, {unread} unread")
                        })
                        .on_click(cx.listener(|view, event: &gpui_kit::ClickEvent, _, cx| {
                            view.showing_notifications = !view.showing_notifications;
                            view.motion = emerge::Emerge::new(Some(event.position()));
                            cx.notify();
                        }))
                        .child(icon(
                            if showing_notifications {
                                IconName::ArrowLeft
                            } else {
                                IconName::Bell
                            },
                            ink,
                        ))
                        .children(
                            (!showing_notifications && unread > 0).then(|| unread.to_string()),
                        ),
                    )
                    .child(
                        materials::control("close-system-menu", &tokens, ControlState::Resting)
                            .aria_label("Close system menu")
                            .on_click(cx.listener(|view, _, _, cx| view.close(cx)))
                            .child(icon(IconName::X, ink)),
                    ),
            )
            .when(showing_notifications, |menu| {
                menu.child(self.notifications(&tokens, cx))
            })
            .when(!showing_notifications, |menu| {
                menu.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_color(secondary)
                        .child(icon(IconName::Calendar, secondary))
                        .children(top_bar::current_date(
                            crate::services::shell_config::DateDisplay::Long,
                        )),
                )
                .children(
                    controls
                        .iter()
                        .map(|control| self.row(*control, &tokens, cx)),
                )
                .children(self.system_status(&tokens, cx))
                .children((!controls.is_empty()).then(|| {
                    div()
                        .text_color(secondary)
                        .text_size(px(12.))
                        .child("Scroll over a control to adjust it")
                }))
            });
        self.motion.panel(window, &tokens, content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::point;

    #[test]
    fn scroll_uses_vertical_direction_and_accumulates_trackpad_pixels() {
        let mut scroll = ScrollSteps::default();
        let now = std::time::Instant::now();
        assert_eq!(scroll.push(ScrollDelta::Lines(point(3., 0.)), now), 0);
        assert_eq!(scroll.push(ScrollDelta::Lines(point(0., -3.)), now), -1);
        assert_eq!(
            scroll.push(ScrollDelta::Pixels(point(px(0.), px(14.))), now),
            0
        );
        assert_eq!(
            scroll.push(ScrollDelta::Pixels(point(px(0.), px(14.))), now),
            1
        );
        assert_eq!(
            scroll.push(ScrollDelta::Pixels(point(px(0.), px(-24.))), now),
            -1
        );
        assert_eq!(
            scroll.push(
                ScrollDelta::Pixels(point(px(0.), px(23.))),
                now + Duration::from_secs(1)
            ),
            0
        );
    }
}
