//! The bar's clock and quick controls.

use super::*;
use crate::services::network::{ConnectionKind, NetworkStatus};
use gpui_kit::assets::IconName;
use gpui_kit::{ScrollDelta, ScrollEvent, Svg};
use std::time::Instant;

pub(crate) fn icon(name: IconName, ink: gpui_kit::Rgba) -> Svg {
    gpui_kit::svg()
        .path(name.path())
        .size(px(15.))
        .text_color(ink)
}

fn volume_icon(value: Option<u8>, muted: bool) -> IconName {
    match (value, muted) {
        (_, true) | (None, _) => IconName::VolumeX,
        (Some(0), _) => IconName::Volume,
        (Some(1..=49), _) => IconName::Volume1,
        (Some(_), _) => IconName::Volume2,
    }
}

fn network_indicator(status: &NetworkStatus) -> (IconName, String) {
    match status {
        NetworkStatus::Unavailable => (IconName::WifiOff, "Network status unavailable".into()),
        NetworkStatus::Disconnected => (IconName::Unplug, "Network disconnected".into()),
        NetworkStatus::Connecting => (IconName::WifiSync, "Connecting to network".into()),
        NetworkStatus::LocalOnly => (IconName::Network, "Local network connected".into()),
        NetworkStatus::Connected { name, kind } => match kind {
            ConnectionKind::Wifi(strength) => (
                match strength {
                    Some(0..=19) => IconName::WifiZero,
                    Some(20..=44) => IconName::WifiLow,
                    Some(45..=69) => IconName::WifiHigh,
                    _ => IconName::Wifi,
                },
                match strength {
                    Some(percent) => format!("{name} · Wi-Fi {percent}%"),
                    None => format!("{name} · Wi-Fi"),
                },
            ),
            ConnectionKind::Ethernet => (IconName::EthernetPort, format!("{name} · Ethernet")),
            ConnectionKind::Other => (IconName::Network, name.clone()),
        },
    }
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
        .h(px(28.))
        .px_1()
        .flex()
        .items_center()
        .gap_1()
        .aria_label(label.clone())
        .child(icon(symbol, ink))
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
            Self::Volume => {
                let volume = shell.device_state().volumes().next();
                let value = volume.map(|volume| volume.volume);
                let muted = volume.is_some_and(|volume| volume.is_muted());
                (volume_icon(value, muted), value, muted)
            }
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
pub(super) struct ControlFeedback {
    volume: Option<Instant>,
    brightness: Option<Instant>,
}

impl ControlFeedback {
    pub fn show_volume(&mut self, now: Instant) {
        self.volume = Some(now + OSD_DURATION);
    }

    pub fn show_brightness(&mut self, now: Instant) {
        self.brightness = Some(now + OSD_DURATION);
    }

    pub fn expire(&mut self, now: Instant) -> bool {
        let mut expired = false;
        for deadline in [&mut self.volume, &mut self.brightness] {
            if deadline.is_some_and(|deadline| now >= deadline) {
                *deadline = None;
                expired = true;
            }
        }
        expired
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
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        if self.system_menu_window.is_some() || self.system_menu_request.is_some() {
            if anchor.is_some() {
                self.retract_system_menu(true, cx);
            } else {
                self.close_system_menu(cx);
            }
            return;
        }
        self.show_system_menu(false, anchor, cx);
    }

    pub(super) fn open_notification_history(
        &mut self,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        self.close_system_menu(cx);
        self.show_system_menu(true, anchor, cx);
    }

    fn show_system_menu(
        &mut self,
        notifications: bool,
        anchor: Option<emerge::OverlayAnchor>,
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
        let height = 214_f32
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
        let motion = self.overlay_motion(
            &mut options,
            "rshell-system-menu",
            self.bar_target.as_ref().map(|target| target.display_id),
            true,
            anchor,
        );
        defer_window_open(
            cx,
            request,
            "system menu",
            options,
            move |window, cx| {
                cx.new(|cx| SystemMenu::new(shell, notifications, motion, window, cx))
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
        if !emerge::retract::<SystemMenu>(
            self.system_menu_window,
            toggle,
            self.tokens.preferences.reduced_motion,
            cx,
        ) {
            self.close_system_menu(cx);
        }
    }

    pub(super) fn close_system_menu(&mut self, cx: &mut Context<Self>) {
        self.tray_menu = None;
        if let Some(request) = self.system_menu_request.take() {
            request.cancel();
        }
        if let Some(window) = self.system_menu_window.take() {
            self.remove_popup(window, cx);
        }
        cx.notify();
    }
}

fn tray_icon(
    shell: &ShellApp,
    entry: &crate::services::tray_dock_state::TrayEntry,
    ink: gpui_kit::Rgba,
) -> gpui_kit::AnyElement {
    let source = shell
        .tray_images
        .get(&entry.identity())
        .cloned()
        .map(gpui_kit::ImageSource::Render)
        .or_else(|| entry.icon_path.clone().map(gpui_kit::ImageSource::from));
    match source {
        Some(source) => img(source)
            .size(px(17.))
            .object_fit(gpui_kit::ObjectFit::Contain)
            .into_any_element(),
        None => icon(IconName::AppWindow, ink).into_any_element(),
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
    let indicators = [Control::Volume, Control::Brightness]
        .into_iter()
        .filter(|control| control.enabled(shell))
        .filter(|control| {
            matches!(control, Control::Volume)
                || (shell.control_feedback.brightness.is_some()
                    && shell.brightness_level().is_some())
        })
        .map(|control| {
            let (symbol, value, muted) = control.reading(shell);
            let label = match (value, muted) {
                (_, true) => "Muted".to_owned(),
                (Some(value), false) => format!("{value}%"),
                (None, false) => "Unavailable".to_owned(),
            };
            let show_value = match control {
                Control::Volume => shell.control_feedback.volume.is_some(),
                Control::Brightness => true,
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
                .children(show_value.then_some(label))
        })
        .collect::<Vec<_>>();
    let date = top_bar::current_date(shell.shell_config.shell.date_display);
    let (network_symbol, network_label) = network_indicator(&shell.network_status);
    let control = materials::control("system-menu", tokens, state)
        .gap_2()
        .aria_label("System menu")
        .child(super::bar_tooltip::attach(
            div()
                .id("network-status")
                .aria_label(network_label.clone())
                .child(icon(network_symbol, ink)),
            "network",
            network_label,
            cx,
        ))
        .children(
            shell
                .device_state()
                .battery()
                .filter(|battery| {
                    shell.shell_config.shell.show_battery
                        && (battery.discharging
                            || shell.shell_config.shell.always_show_battery_on_bar)
                })
                .map(|battery| {
                    super::bar_tooltip::attach(
                        battery_indicator("bar-battery", battery, ink),
                        "battery",
                        format!("Battery {}%", battery.percentage),
                        cx,
                    )
                }),
        )
        .children(shell.clipboard_history_enabled().then(|| {
            div()
                .id("bar-clipboard")
                .aria_label("Clipboard history")
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|shell, event: &gpui_kit::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let bounds = Bounds::new(
                            gpui_kit::point(event.position.x - px(8.), px(4.)),
                            size(px(16.), px(28.)),
                        );
                        shell.toggle_clipboard_history(
                            emerge::OverlayAnchor::from_bar(bounds, window, cx, shell),
                            cx,
                        );
                    }),
                )
                .child(icon(IconName::Clipboard, ink))
        }))
        .children(shell.shell_config.shell.show_tray.then(|| {
            div().flex().items_center().gap_1().children(
                shell
                    .tray_dock
                    .trays()
                    .filter(|entry| entry.visible)
                    .take(6)
                    .map(|entry| tray_icon(shell, entry, ink)),
            )
        }))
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
        );
    emerge::trigger(control, cx, |shell, bounds, window, cx| {
        shell.toggle_system_menu(
            emerge::OverlayAnchor::from_bar(bounds, window, cx, shell),
            cx,
        );
    })
}

use crate::services::{
    status_notifier::MenuItem, tray_dock_state::TrayItemIdentity, tray_worker::TrayCommand,
};

pub(super) struct TrayMenu {
    identity: TrayItemIdentity,
    parents: Vec<i32>,
    pub(super) items: Option<Result<Vec<MenuItem>, String>>,
}

impl ShellApp {
    fn request_tray_menu(&mut self, identity: TrayItemIdentity, parents: Vec<i32>) {
        self.tray_menu_request = self.tray_menu_request.wrapping_add(1);
        let parent = parents.last().copied().unwrap_or(0);
        let sent = self.tray_worker.as_ref().is_some_and(|worker| {
            worker
                .cmd_tx
                .send(TrayCommand::Menu(
                    self.tray_menu_request,
                    identity.clone(),
                    parent,
                ))
                .is_ok()
        });
        self.tray_menu = Some(TrayMenu {
            identity,
            parents,
            items: (!sent).then(|| Err("Tray worker unavailable".into())),
        });
    }
}

struct SystemMenu {
    shell: Entity<ShellApp>,
    focus: FocusHandle,
    showing_notifications: bool,
    motion: emerge::Emerge,
    page_motion: emerge::Emerge,
    _observe_shell: Subscription,
}

impl emerge::EmergeView for SystemMenu {
    fn motion(&mut self) -> &mut emerge::Emerge {
        &mut self.motion
    }
}

impl SystemMenu {
    fn new(
        shell: Entity<ShellApp>,
        notifications: bool,
        motion: emerge::Emerge,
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
            motion,
            page_motion: emerge::Emerge::settled(),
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

    fn shortcuts_and_tray(&self, tokens: &Tokens, cx: &mut Context<Self>) -> gpui_kit::Div {
        let (_, ink, _) = materials::frost_palette(tokens);
        let shell = self.shell.read(cx);
        let mut row = div().flex().flex_wrap().items_center().gap_1();
        for (id, label, symbol) in [
            ("settings", "Settings", IconName::Settings),
            ("diagnostics", "Diagnostics", IconName::Info),
            ("clipboard", "Clipboard history", IconName::Clipboard),
        ] {
            if id == "clipboard" && !shell.clipboard_history_enabled() {
                continue;
            }
            row = row.child(
                materials::control(id, tokens, ControlState::Resting)
                    .aria_label(label)
                    .tooltip({
                        let tokens = tokens.clone();
                        move |_, cx| super::bar_tooltip::inline(label.into(), &tokens, cx)
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let shell = view.shell.clone();
                        cx.defer(move |cx| {
                            shell.update(cx, |shell, cx| match id {
                                "settings" => {
                                    shell.toggle_settings(cx);
                                }
                                "diagnostics" => shell.toggle_diagnostics(cx),
                                _ => shell.toggle_clipboard_history(None, cx),
                            })
                        });
                    }))
                    .child(icon(symbol, ink)),
            );
        }
        if shell.shell_config.shell.show_tray {
            for entry in shell.tray_dock.trays().filter(|entry| entry.visible) {
                let identity = entry.identity();
                let title = entry
                    .title
                    .as_ref()
                    .or(entry.tooltip.as_ref())
                    .cloned()
                    .unwrap_or_else(|| identity.bus_name.clone());
                let image = tray_icon(shell, entry, ink);
                let menu_only = entry.menu_only;
                let right = identity.clone();
                row = row.child(
                    materials::control(
                        format!("tray-{}{}", identity.bus_name, identity.object_path),
                        tokens,
                        ControlState::Resting,
                    )
                    .aria_label(title.clone())
                    .tooltip({
                        let tokens = tokens.clone();
                        move |_, cx| super::bar_tooltip::inline(title.clone(), &tokens, cx)
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.shell.update(cx, |shell, cx| {
                            if menu_only {
                                shell.request_tray_menu(identity.clone(), Vec::new());
                            } else {
                                shell.activate_tray_item(identity.clone());
                            }
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, _, _, cx| {
                            view.shell.update(cx, |shell, cx| {
                                shell.request_tray_menu(right.clone(), Vec::new());
                                cx.notify();
                            });
                        }),
                    )
                    .child(image),
                );
            }
        }
        row
    }

    fn tray_menu(&self, tokens: &Tokens, cx: &mut Context<Self>) -> gpui_kit::Div {
        let shell = self.shell.read(cx);
        let Some(menu) = &shell.tray_menu else {
            return div();
        };
        let identity = menu.identity.clone();
        let parents = menu.parents.clone();
        let history = parents.clone();
        let back = identity.clone();
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let mut list = div()
            .id("tray-menu-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                materials::control("tray-menu-back", tokens, ControlState::Resting)
                    .child(icon(IconName::ArrowLeft, ink))
                    .child("Back")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.shell.update(cx, |shell, cx| {
                            let mut previous = history.clone();
                            if previous.pop().is_some() {
                                shell.request_tray_menu(back.clone(), previous);
                            } else {
                                shell.tray_menu = None;
                            }
                            cx.notify();
                        });
                    })),
            );
        match &menu.items {
            None => list = list.child("Loading menu…"),
            Some(Err(message)) => list = list.child(message.clone()),
            Some(Ok(items)) if items.is_empty() => list = list.child("No menu entries"),
            Some(Ok(items)) => {
                for item in items {
                    if item.separator {
                        list = list.child(
                            div()
                                .h(px(1.))
                                .flex_shrink_0()
                                .bg(materials::bar_edge(tokens)),
                        );
                        continue;
                    }
                    let target = identity.clone();
                    let path = parents.clone();
                    let id = item.id;
                    let submenu = item.submenu;
                    let label = format!(
                        "{}{}{}",
                        match item.checked {
                            Some(true) => "✓ ",
                            Some(false) => "○ ",
                            None => "",
                        },
                        item.label,
                        if submenu { " ›" } else { "" }
                    );
                    let row = materials::control(
                        format!("tray-menu-{id}"),
                        tokens,
                        ControlState::Resting,
                    )
                    .child(label);
                    list = list.child(if item.enabled {
                        row.on_click(cx.listener(move |view, _, _, cx| {
                            view.shell.update(cx, |shell, cx| {
                                if submenu {
                                    let mut path = path.clone();
                                    path.push(id);
                                    shell.request_tray_menu(target.clone(), path);
                                } else {
                                    if let Some(worker) = &shell.tray_worker {
                                        let _ = worker
                                            .cmd_tx
                                            .send(TrayCommand::Choose(target.clone(), id));
                                    }
                                    shell.tray_menu = None;
                                }
                                cx.notify();
                            });
                        }))
                    } else {
                        row.text_color(secondary).opacity(0.65)
                    });
                }
            }
        }
        div().flex_1().min_h(px(0.)).flex().flex_col().child(list)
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

    fn network_status(&self, tokens: &Tokens, cx: &App) -> gpui_kit::Div {
        let (symbol, label) = network_indicator(&self.shell.read(cx).network_status);
        let secondary = materials::frost_palette(tokens).2;
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_color(secondary)
            .child(icon(symbol, secondary))
            .child(div().min_w(px(0.)).truncate().child(label))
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
        let showing_tray = shell.tray_menu.is_some();
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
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
                    .child(emerge::trigger(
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
                        cx,
                        |view, bounds, _, cx| {
                            let origin = view.motion.local_origin(bounds.center());
                            view.showing_notifications = !view.showing_notifications;
                            view.page_motion = emerge::Emerge::new(Some(origin));
                            cx.notify();
                        },
                    ))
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
            .when(!showing_notifications && showing_tray, |menu| {
                menu.child(self.tray_menu(&tokens, cx))
            })
            .when(!showing_notifications && !showing_tray, |menu| {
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
                .child(self.network_status(&tokens, cx))
                .child(self.shortcuts_and_tray(&tokens, cx))
                .children((!controls.is_empty()).then(|| {
                    div()
                        .text_color(secondary)
                        .text_size(px(12.))
                        .child("Scroll over a control to adjust it")
                }))
            });
        let page_size = self.motion.content_size(window.viewport_size());
        let (content, outline) = self.page_motion.page(window, &tokens, page_size, content);
        self.motion
            .panel_with_page(window, &tokens, content, outline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjustment_feedback_expires_independently_and_restarts_on_change() {
        let mut feedback = ControlFeedback::default();
        let now = Instant::now();
        let shortly_after = now + Duration::from_millis(300);
        feedback.show_volume(now);
        feedback.show_brightness(shortly_after);
        assert!(!feedback.expire(now));
        feedback.show_volume(shortly_after + Duration::from_millis(300));
        assert!(!feedback.expire(now + OSD_DURATION));
        assert!(feedback.expire(shortly_after + OSD_DURATION));
        assert!(feedback.volume.is_some());
        assert!(feedback.brightness.is_none());
        assert!(feedback.expire(shortly_after + OSD_DURATION + Duration::from_millis(300)));
        assert!(feedback.volume.is_none());
    }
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
