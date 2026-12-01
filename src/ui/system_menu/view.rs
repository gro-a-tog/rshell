//! The bar's clock and quick controls.

use std::sync::PoisonError;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::{
    App, Bounds, Context, Entity, FocusHandle, IntoElement, MouseButton, Render, Role, ScrollDelta,
    ScrollEvent, Subscription, Svg, Window, WindowBounds, WindowOptions, div, img, prelude::*, px,
    size,
};

use crate::services::network::{ConnectionKind, NetworkStatus};
use crate::services::quick_controls;
use crate::theme::{ControlState, MaterialType, Tokens, controls, materials};
use crate::ui::clipboard::ClipboardHistoryView;
use crate::ui::diagnostics::DiagnosticsView;
use crate::ui::osd::mishap;
use crate::ui::settings::SettingsPanel;
use crate::ui::shell::{DeferredWindowRequest, ShellApp, defer_window_open};
use crate::ui::{emerge, tooltip};

/// The layer-shell namespace of the system menu and the panels it shows.
pub(in crate::ui) const NAMESPACE: &str = "rshell-system-menu";

pub(in crate::ui) fn icon(name: IconName, ink: gpui_kit::Rgba) -> Svg {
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

pub(super) fn battery_indicator(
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
pub(in crate::ui) struct SystemScroll {
    volume: ScrollSteps,
    brightness: ScrollSteps,
    display_brightness: std::collections::BTreeMap<String, ScrollSteps>,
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

    pub(in crate::ui) fn toggle_system_menu(
        &mut self,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        if self.system_menu_window.is_some() || self.system_menu_request.is_some() {
            if self.system_menu_entry == Some(MenuEntry::Sensors) {
                self.close_system_menu(cx);
                self.show_system_menu(MenuEntry::Controls, anchor, cx);
            } else if anchor.is_some() {
                self.retract_system_menu(true, cx);
            } else {
                self.close_system_menu(cx);
            }
            return;
        }
        self.show_system_menu(MenuEntry::Controls, anchor, cx);
    }

    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) -> String {
        if self.settings_entity.is_some() || self.system_menu_entry == Some(MenuEntry::Settings) {
            self.close_system_menu(cx);
            "closed".to_owned()
        } else {
            self.close_system_menu(cx);
            self.show_system_menu(MenuEntry::Settings, None, cx);
            "opened".to_owned()
        }
    }

    fn toggle_sensor_menu(
        &mut self,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        if self.system_menu_entry == Some(MenuEntry::Sensors) {
            self.retract_system_menu(true, cx);
        } else {
            self.close_system_menu(cx);
            self.show_system_menu(MenuEntry::Sensors, anchor, cx);
        }
    }

    fn show_system_menu(
        &mut self,
        entry: MenuEntry,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        self.close_notification_toast(cx);
        self.close_clipboard_history(cx);
        self.close_launcher(cx);
        self.refresh_display_brightness();
        self.system_scroll.display_brightness.clear();
        if self.overview_visible() || self.overview_window_request.is_some() {
            self.hide_overview(cx);
        }

        let request = DeferredWindowRequest::default();
        self.system_menu_request = Some(request.clone());
        self.system_menu_entry = Some(entry);
        let shell = cx.entity();
        let show_keyboard = self.shell_config.shell.show_keyboard_layout;
        let show_battery = self.shell_config.shell.show_battery;
        let height = 214_f32
            + 66.
                * (usize::from(Control::Volume.enabled(self))
                    + if Control::Brightness.enabled(self) {
                        self.output_router.outputs().count()
                    } else {
                        0
                    }) as f32
            + if show_keyboard || show_battery {
                48.
            } else {
                0.
            };
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(0.), px(0.)),
                size(
                    px(384.),
                    px(height.max(if entry == MenuEntry::Sensors {
                        306.
                    } else {
                        400.
                    })),
                ),
            ))),
            focus: true,
            ..Default::default()
        };
        let motion = self.overlay_motion(
            &mut options,
            NAMESPACE,
            self.bar_target.as_ref().map(|target| target.display_id),
            true,
            anchor,
            cx,
        );
        defer_window_open(
            cx,
            request,
            "system menu",
            options,
            move |window, cx| cx.new(|cx| SystemMenu::new(shell, entry, motion, window, cx)),
            |shell, handle| {
                shell.system_menu_request = None;
                shell.system_menu_window = Some(handle);
            },
            |shell| {
                shell.system_menu_request = None;
                shell.system_menu_entry = None;
                shell.osd.fail(
                    mishap::Mishap::Open(mishap::Surface::SystemMenu),
                    crate::Error::custom("could not open the layer surface"),
                    &mut shell.failure_history,
                );
            },
        );
    }

    pub(in crate::ui) fn retract_system_menu(&mut self, toggle: bool, cx: &mut Context<Self>) {
        if !emerge::retract::<SystemMenu>(
            self.system_menu_window,
            toggle,
            emerge::Timing::new(&self.tokens),
            cx,
        ) {
            self.close_system_menu(cx);
        }
    }

    pub(in crate::ui) fn close_system_menu(&mut self, cx: &mut Context<Self>) {
        self.tray_menu = None;
        self.system_menu_entry = None;
        self.settings_entity = None;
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

fn sensor_indicators(sample: &crate::services::sensors::Sample) -> impl Iterator<Item = String> {
    let processor = |label, usage: Option<u8>, heat: Option<f32>| match (usage, heat) {
        (Some(usage), Some(heat)) => Some(format!("{label} {usage}% · {heat:.0}°")),
        (Some(usage), None) => Some(format!("{label} {usage}%")),
        (None, Some(heat)) => Some(format!("{label} {heat:.0}°")),
        (None, None) => None,
    };
    let memory = sample
        .memory
        .filter(|(_, total)| *total > 0)
        .map(|(used, total)| {
            let percent = (used.min(total) as f64 / total as f64 * 100.).round() as u8;
            format!("RAM {percent}%")
        });
    [
        processor("CPU", sample.cpu, sample.cpu_temperature),
        memory,
        processor("GPU", sample.gpu_busy, sample.gpu_temperature),
    ]
    .into_iter()
    .flatten()
}

pub(in crate::ui) fn render_sensor_trigger(
    shell: &ShellApp,
    tokens: &Tokens,
    cx: &mut Context<ShellApp>,
) -> impl IntoElement {
    let open = shell.system_menu_entry == Some(MenuEntry::Sensors);
    let control = materials::control("sensor-menu", tokens, ControlState::Resting)
        .aria_label("System sensors")
        .gap_2()
        .when(!open, |control| {
            tooltip::attach(control, "sensors", "System sensors".into(), cx)
        })
        .child(icon(IconName::Activity, materials::bar_inks(tokens).0))
        .children(sensor_indicators(&shell.sensors));
    emerge::bar_trigger(
        "sensor-menu-fade",
        control,
        open,
        tokens,
        cx,
        |shell, bounds, window, cx| {
            shell.toggle_sensor_menu(
                emerge::OverlayAnchor::from_bar(bounds, window, cx, shell),
                cx,
            );
        },
    )
}

pub(in crate::ui) fn render_trigger(
    shell: &ShellApp,
    tokens: &Tokens,
    cx: &mut Context<ShellApp>,
) -> impl IntoElement {
    let (ink, _) = materials::bar_inks(tokens);
    let open = shell.system_menu_entry != Some(MenuEntry::Sensors)
        && (shell.system_menu_window.is_some() || shell.system_menu_request.is_some());
    // The volume indicator is an icon that follows the level, the mute
    // state, and an unavailable sink. The OSD pill shows the value when it
    // changes, so the bar keeps its width.
    let control = Control::Volume;
    let volume = control.enabled(shell).then(|| {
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
            .aria_label(format!("{}: {label}", control.label()))
            .on_scroll(cx.listener(move |shell, event: &ScrollEvent, _, _| {
                shell.scroll_system_control(control, event);
            }))
            .child(icon(symbol, ink))
    });
    let date = shell.date(shell.shell_config.shell.date_display);
    let (network_symbol, network_label) = network_indicator(&shell.network_status);
    let control = materials::control("system-menu", tokens, ControlState::Resting)
        .gap_2()
        .aria_label("System menu")
        .child(tooltip::attach(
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
                    tooltip::attach(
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
        .children(volume)
        .children(shell.weather.as_ref().map(|weather| {
            let label = format!("Lima, {}, {}°C", weather.condition, weather.temperature);
            tooltip::attach(
                div()
                    .id("bar-weather")
                    .aria_label(label.clone())
                    .child(format!("{}°C", weather.temperature)),
                "weather",
                label,
                cx,
            )
        }))
        .children(shell.shell_config.shell.show_lock_keys.then(|| {
            div().flex().items_center().gap_1().children(
                crate::services::lock_keys::labels(shell.lock_keys).map(|label| div().child(label)),
            )
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(shell.time())
                .children(date),
        );
    emerge::bar_trigger(
        "system-menu-fade",
        control,
        open,
        tokens,
        cx,
        |shell, bounds, window, cx| {
            shell.toggle_system_menu(
                emerge::OverlayAnchor::from_bar(bounds, window, cx, shell),
                cx,
            );
        },
    )
}

use crate::services::{
    status_notifier::MenuItem, tray_dock_state::TrayItemIdentity, tray_worker::TrayCommand,
};

pub(in crate::ui) struct TrayMenu {
    identity: TrayItemIdentity,
    parents: Vec<i32>,
    pub(in crate::ui) items: Option<Result<Vec<MenuItem>, crate::Failure>>,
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
            items: (!sent).then(|| Err(crate::Error::custom("Tray worker unavailable").into())),
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum MenuEntry {
    Controls,
    Settings,
    Sensors,
}

pub(in crate::ui) struct SystemMenu {
    shell: Entity<ShellApp>,
    focus: FocusHandle,
    showing_notifications: bool,
    settings: Option<Entity<SettingsPanel>>,
    information: Option<Entity<DiagnosticsView>>,
    clipboard: Option<Entity<ClipboardHistoryView>>,
    showing_sensors: bool,
    quick_controls: Option<quick_controls::State>,
    quick_request: u64,
    quick_pending: bool,
    quick_error: Option<crate::Error>,
    confirm_logout: bool,
    motion: emerge::Emerge,
    page_motion: emerge::Emerge,

    /// Where each of the menu's own scrolling pages is scrolled to.
    scrolls: Scrolls,
    _observe_shell: Subscription,
}

/// The scroll handles of the menu's own pages. Each page brings the control
/// that takes the keyboard into view.
#[derive(Default)]
struct Scrolls {
    home: gpui_kit::ScrollHandle,
    quick_controls: gpui_kit::ScrollHandle,
    notifications: gpui_kit::ScrollHandle,
    tray_menu: gpui_kit::ScrollHandle,
}

impl emerge::EmergeView for SystemMenu {
    fn motion(&mut self) -> &mut emerge::Emerge {
        &mut self.motion
    }
}

impl SystemMenu {
    fn new(
        shell: Entity<ShellApp>,
        entry: MenuEntry,
        motion: emerge::Emerge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let observe_shell = cx.observe(&shell, |_, _, cx| cx.notify());
        let mut menu = Self {
            shell,
            focus,
            showing_notifications: false,
            settings: None,
            information: None,
            clipboard: None,
            showing_sensors: entry == MenuEntry::Sensors,
            quick_controls: None,
            quick_request: 0,
            quick_pending: false,
            quick_error: None,
            confirm_logout: false,
            motion,
            page_motion: emerge::Emerge::settled(),
            scrolls: Scrolls::default(),
            _observe_shell: observe_shell,
        };
        if entry == MenuEntry::Settings {
            menu.open_settings(window, cx);
        }
        menu
    }

    fn close(&self, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        cx.defer(move |cx| shell.update(cx, |shell, cx| shell.retract_system_menu(false, cx)));
    }

    fn open_sensors(&mut self, bounds: Bounds<gpui_kit::Pixels>, cx: &mut Context<Self>) {
        self.showing_sensors = true;
        self.page_motion = emerge::Emerge::new(Some(self.motion.local_origin(bounds.center())));
        cx.notify();
    }

    pub(in crate::ui) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shell = self.shell.read(cx);
        let wallpaper = shell.wallpaper_runtime.settings().clone();
        let config = shell.shell_config.clone();
        let settings =
            cx.new(|cx| SettingsPanel::new(self.shell.clone(), window, cx, wallpaper, config));
        self.shell.update(cx, |shell, cx| {
            shell.settings_entity = Some(settings.clone());
            cx.notify();
        });
        self.settings = Some(settings);
        cx.notify();
    }

    #[cfg(test)]
    pub(in crate::ui) fn showing_information(&self) -> bool {
        self.information.is_some()
    }

    #[cfg(test)]
    pub(in crate::ui) fn showing_clipboard(&self) -> bool {
        self.clipboard.is_some()
    }

    #[cfg(test)]
    pub(in crate::ui) fn retracting(&self) -> bool {
        self.motion.retracting()
    }

    pub(in crate::ui) fn open_information(&mut self, cx: &mut Context<Self>) {
        self.information = Some(cx.new(|cx| DiagnosticsView::new(self.shell.clone(), cx)));
        cx.notify();
    }

    pub(in crate::ui) fn open_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clipboard =
            Some(cx.new(|cx| ClipboardHistoryView::new(self.shell.clone(), NAMESPACE, window, cx)));
        cx.notify();
    }

    pub(in crate::ui) fn back_to_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.take().is_some() {
            self.shell.update(cx, |shell, cx| {
                shell.settings_entity = None;
                if shell.system_menu_entry == Some(MenuEntry::Settings) {
                    shell.system_menu_entry = Some(MenuEntry::Controls);
                }
                cx.notify();
            });
        }
        self.information = None;
        self.clipboard = None;
        self.quick_controls = None;
        self.quick_pending = false;
        self.showing_sensors = false;
        self.showing_notifications = false;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn sensor_readings(
        sensors: &crate::services::sensors::Sample,
        tokens: &Tokens,
    ) -> impl IntoElement + use<> {
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let percent = |value: Option<u8>| value.map(|value| format!("{value}%"));
        let temperature = |value: Option<f32>| value.map(|value| format!("{value:.0} °C"));
        let usage = |reading: Option<(u64, u64)>| {
            reading.map(|(used, total)| {
                if total == 0 {
                    "Off".to_owned()
                } else {
                    format!("{} / {}", sensor_size(used), sensor_size(total))
                }
            })
        };
        let speed = |value: Option<u64>| value.map(|value| format!("{}/s", sensor_size(value)));
        let mut list = div()
            .id("sensor-readings")
            .min_h(px(0.))
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (label, value) in [
            ("CPU usage", percent(sensors.cpu)),
            ("CPU temperature", temperature(sensors.cpu_temperature)),
            ("Memory", usage(sensors.memory)),
            ("Swap", usage(sensors.swap)),
            ("Download", speed(sensors.receive)),
            ("Upload", speed(sensors.transmit)),
            ("GPU usage", percent(sensors.gpu_busy)),
            ("GPU temperature", temperature(sensors.gpu_temperature)),
        ] {
            let row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .min_h(px(30.))
                .child(div().text_color(ink).child(label))
                .child(
                    div()
                        .text_color(secondary)
                        .child(value.unwrap_or_else(|| "Unavailable".to_owned())),
                );
            list = list.child(materials::utility_element(
                row,
                ControlState::Resting,
                tokens,
            ));
        }
        list
    }

    fn open_quick_controls(&mut self, bounds: Bounds<gpui_kit::Pixels>, cx: &mut Context<Self>) {
        self.quick_controls = Some(quick_controls::State::default());
        self.confirm_logout = false;
        self.page_motion = emerge::Emerge::new(Some(self.motion.local_origin(bounds.center())));
        self.request_quick_controls(None, cx);
    }

    fn request_quick_controls(
        &mut self,
        action: Option<quick_controls::Action>,
        cx: &mut Context<Self>,
    ) {
        if self.quick_pending {
            return;
        }
        self.quick_pending = true;
        self.quick_error = None;
        self.quick_request = self.quick_request.wrapping_add(1);
        let request = self.quick_request;
        let update = cx
            .background_executor()
            .spawn(async move { quick_controls::run(action) });
        cx.spawn(async move |view, cx| {
            let result = update.await;
            let _ = view.update(cx, |view, cx| {
                if view.quick_request != request || view.quick_controls.is_none() {
                    return;
                }
                view.quick_pending = false;
                match result {
                    Ok((state, error)) => {
                        if let Some(state) = state {
                            view.quick_controls = Some(state);
                        }
                        view.quick_error = error;
                    }
                    Err(error) => view.quick_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn quick_controls(&self, tokens: &Tokens, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (_, _, secondary) = materials::frost_palette(tokens);
        let list = div()
            .id("system-quick-controls")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2();
        // A scrolling list clips its rows, so it keeps a focus ring's room
        // around them, and it brings the row that takes the keyboard into
        // view.
        let list = controls::ring_room(list, controls::FocusShape::Rectangle, tokens);
        let mut list = controls::reveal_focus(list, &self.scrolls.quick_controls);
        if let Some(state) = &self.quick_controls {
            let pending = self.quick_pending;
            for (id, label, enabled) in [
                ("wifi", "Wi-Fi", state.wifi),
                ("bluetooth", "Bluetooth", state.bluetooth),
            ] {
                let value = match enabled {
                    Some(true) if id == "wifi" => match &self.shell.read(cx).network_status {
                        NetworkStatus::Connected {
                            name,
                            kind: ConnectionKind::Wifi(Some(strength)),
                        } => format!("{name} · {strength}%"),
                        _ => "On".into(),
                    },
                    Some(true) => match state.bluetooth_connected {
                        Some(count) => format!("{count} connected"),
                        None => "On".into(),
                    },
                    Some(false) => "Off".into(),
                    None => "Unavailable".into(),
                };
                list = list.child(
                    materials::control(id, tokens, ControlState::Resting)
                        .w_full()
                        .gap_2()
                        .role(Role::Switch)
                        .aria_toggled(controls::toggled(enabled == Some(true)))
                        .aria_label(format!("{label}, {value}"))
                        .child(label)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_right()
                                .child(value),
                        )
                        .children(enabled.map(|on| controls::switch(on, tokens)))
                        .when_some(enabled.filter(|_| !pending), |button, enabled| {
                            button.on_click(cx.listener(move |view, _, _, cx| {
                                let action = if id == "wifi" {
                                    quick_controls::RadioOrPower::Wifi(!enabled)
                                } else {
                                    quick_controls::RadioOrPower::Bluetooth(!enabled)
                                };
                                view.request_quick_controls(
                                    Some(quick_controls::Action::RadioOrPower(action)),
                                    cx,
                                );
                            }))
                        }),
                );
            }
            list = list.child(div().mt_2().text_color(secondary).child("Power profile"));
            if state.profiles.is_empty() && !pending {
                list = list.child(
                    div()
                        .text_color(secondary)
                        .child("Power profiles unavailable"),
                );
            }
            for profile in &state.profiles {
                let name = match profile.as_str() {
                    "balanced" => "Balanced",
                    "power-saver" => "Power Saver",
                    "performance" => "Performance",
                    _ => profile,
                };
                let selected = state.power.as_ref() == Some(profile);
                let profile_id = profile.clone();
                list = list.child(
                    materials::control(
                        format!("power-{profile}"),
                        tokens,
                        if selected {
                            ControlState::Selected
                        } else {
                            ControlState::Resting
                        },
                    )
                    .aria_selected(selected)
                    .w_full()
                    .justify_between()
                    .child(name.to_owned())
                    .children(selected.then_some("Active"))
                    .when(!selected && !pending, |button| {
                        button.on_click(cx.listener(move |view, _, _, cx| {
                            view.request_quick_controls(
                                Some(quick_controls::Action::RadioOrPower(
                                    quick_controls::RadioOrPower::Power(profile_id.clone()),
                                )),
                                cx,
                            );
                        }))
                    }),
                );
            }
        }
        if self.quick_pending {
            list = list.child(
                div()
                    .text_color(secondary)
                    .child("Reading system settings…"),
            );
        }
        if let Some(error) = &self.quick_error {
            list = list.child(div().text_color(secondary).child(error.to_string()));
        }
        list = list.child(
            div()
                .flex()
                .gap_2()
                .child(
                    materials::control("lock-session", tokens, ControlState::Resting)
                        .child("Lock")
                        .when(!self.quick_pending, |button| {
                            button.on_click(cx.listener(|view, _, _, cx| {
                                view.confirm_logout = false;
                                view.request_quick_controls(
                                    Some(quick_controls::Action::Session(
                                        quick_controls::SessionAction::Lock,
                                    )),
                                    cx,
                                );
                            }))
                        }),
                )
                .child(
                    materials::control("logout-session", tokens, ControlState::Resting)
                        .child("Log Out")
                        .when(!self.quick_pending && !self.confirm_logout, |button| {
                            button.on_click(cx.listener(|view, _, _, cx| {
                                view.confirm_logout = true;
                                cx.notify();
                            }))
                        }),
                ),
        );
        if self.confirm_logout {
            list = list.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        materials::control("cancel-logout", tokens, ControlState::Resting)
                            .child("Cancel")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.confirm_logout = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        materials::control("confirm-logout", tokens, ControlState::Resting)
                            .child("Confirm Log Out")
                            .when(!self.quick_pending, |button| {
                                button.on_click(cx.listener(|view, _, _, cx| {
                                    view.confirm_logout = false;
                                    view.request_quick_controls(
                                        Some(quick_controls::Action::Session(
                                            quick_controls::SessionAction::LogOut,
                                        )),
                                        cx,
                                    );
                                }))
                            }),
                    ),
            );
        }
        list
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn notifications(&self, tokens: &Tokens, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shell = self.shell.read(cx);
        let (_, _, secondary) = materials::frost_palette(tokens);
        let count = shell.notification_unread_count();
        let coord = shell
            .notification_coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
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

        let list = div()
            .id("notifications-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2();
        let list = controls::ring_room(list, controls::FocusShape::Rectangle, tokens);
        let mut list = controls::reveal_focus(list, &self.scrolls.notifications);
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
                        .unwrap_or_else(PoisonError::into_inner)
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
                    .rounded(px(tokens.inset_radius()))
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
                    .unwrap_or_else(PoisonError::into_inner)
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
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(emerge::trigger(
                materials::control("show-system-sensors", tokens, ControlState::Resting)
                    .aria_label("System sensors")
                    .child("Sensors"),
                cx,
                |view, bounds, _, cx| view.open_sensors(bounds, cx),
            ));
        row = row.child(emerge::trigger(
            materials::control("show-quick-controls", tokens, ControlState::Resting)
                .child("Connections & power"),
            cx,
            |view, bounds, _, cx| view.open_quick_controls(bounds, cx),
        ));
        let awake = shell.keep_awake.is_some();
        let pending = shell.keep_awake_pending;
        row = row.child(
            materials::control("keep-awake", tokens, ControlState::Resting)
                .gap_2()
                .role(Role::Switch)
                .aria_toggled(controls::toggled(awake))
                .aria_label("Keep Awake")
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(icon(IconName::Coffee, ink))
                        .child(if pending {
                            "Starting…"
                        } else if awake {
                            "Awake · On"
                        } else {
                            "Keep Awake"
                        }),
                )
                .child(controls::switch(awake, tokens))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.shell
                        .update(cx, |shell, cx| shell.toggle_keep_awake(cx));
                })),
        );
        for (id, label, symbol) in [
            ("settings", "Settings", IconName::Settings),
            ("information", "Information", IconName::Info),
            ("overview", "Overview", IconName::LayoutDashboard),
            ("clipboard", "Clipboard history", IconName::Clipboard),
        ] {
            if id == "clipboard" && !shell.clipboard_history_enabled() {
                continue;
            }
            row = row.child(emerge::trigger(
                materials::control(id, tokens, ControlState::Resting)
                    .aria_label(label)
                    .tooltip({
                        let tokens = tokens.clone();
                        move |_, cx| tooltip::inline(label.into(), &tokens, cx)
                    })
                    .child(icon(symbol, ink)),
                cx,
                move |view, bounds, window, cx| {
                    match id {
                        "settings" => view.open_settings(window, cx),
                        "information" => view.open_information(cx),
                        "clipboard" => view.open_clipboard(window, cx),
                        _ => {
                            let shell = view.shell.clone();
                            cx.defer(move |cx| {
                                shell.update(cx, |shell, cx| shell.toggle_overview(cx))
                            });
                            return;
                        }
                    }
                    view.page_motion =
                        emerge::Emerge::new(Some(view.motion.local_origin(bounds.center())));
                    cx.notify();
                },
            ));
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
                        move |_, cx| tooltip::inline(title.clone(), &tokens, cx)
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
        let list = div()
            .id("tray-menu-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        let list = controls::ring_room(list, controls::FocusShape::Rectangle, tokens);
        let mut list = controls::reveal_focus(list, &self.scrolls.tray_menu).child(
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
            Some(Err(message)) => list = list.child(message.to_string()),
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
        output: Option<&str>,
        tokens: &Tokens,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let shell_state = self.shell.read(cx);
        let (symbol, mut value, muted) = control.reading(shell_state);
        let mut name = control.label().to_owned();
        let mut software = false;
        let mut unavailable = None;
        if let Some(output) = output {
            name = format!("Brightness · {output}");
            let reading = shell_state.display_brightness.get(output);
            value = reading
                .and_then(|reading| reading.as_ref().ok())
                .map(|reading| {
                    software = reading.software;
                    reading.percent
                });
            unavailable = reading
                .and_then(|reading| reading.as_ref().err())
                .map(ToString::to_string);
        }
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let label = match (value, muted) {
            (_, true) => "Muted".to_owned(),
            (Some(value), false) => format!("{value}%"),
            (None, false) if output.is_some() && unavailable.is_none() => "Checking…".to_owned(),
            (None, false) => "Unavailable".to_owned(),
        };
        let accessible_name = if software {
            format!("Software {name}")
        } else {
            name.clone()
        };
        let accessible_label = format!("{accessible_name}: {label}");
        let title = if software {
            format!("Software · {}", output.unwrap_or_default())
        } else {
            name.clone()
        };
        let button = |direction: i8, symbol, word, cx: &mut Context<Self>| {
            let shell = self.shell.clone();
            let output = output.map(str::to_owned);
            materials::control(format!("{name}-{word}"), tokens, ControlState::Resting)
                .flex_shrink_0()
                .aria_label(format!("{word} {accessible_name}"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    shell.update(cx, |shell, _| {
                        if let Some(output) = &output {
                            shell.adjust_display_brightness(output, direction);
                        } else {
                            control.adjust(shell, direction);
                        }
                    });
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
        let output = output.map(str::to_owned);
        div()
            .id(name.clone())
            .aria_label(accessible_label)
            .p_2()
            .rounded(px(tokens.inset_radius()))
            .bg(materials::resolve_style(ControlState::Resting, MaterialType::Utility, tokens).0)
            .on_scroll(cx.listener(move |_, event: &ScrollEvent, _, cx| {
                shell.update(cx, |shell, _| {
                    if let Some(output) = &output {
                        let scroll = shell
                            .system_scroll
                            .display_brightness
                            .entry(output.clone())
                            .or_default();
                        let steps = scroll.push(event.delta, Instant::now());
                        shell.adjust_display_brightness(output, steps);
                    } else {
                        shell.scroll_system_control(control, event);
                    }
                });
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_shrink_0().child(icon(symbol, ink)))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(title))
                    .child(div().flex_shrink_0().text_color(secondary).child(label))
                    .children(buttons.into_iter().flatten()),
            )
            .children(unavailable.map(|error| {
                div()
                    .text_size(px(11.))
                    .text_color(secondary)
                    .truncate()
                    .child(error)
            }))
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

fn sensor_size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GiB", bytes as f64 / (1_u64 << 30) as f64)
    } else if bytes >= 1 << 20 {
        format!("{:.1} MiB", bytes as f64 / (1_u64 << 20) as f64)
    } else if bytes >= 1 << 10 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{bytes} B")
    }
}

impl Render for SystemMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Opening a page removes the control that had focus. The menu takes
        // focus back, so Tab and Escape still reach it.
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        let shell = self.shell.read(cx);
        let tokens = shell.surface_tokens(NAMESPACE, None, window);
        let time = shell.time();
        let unread = shell.notification_unread_count();
        let showing_tray = shell.tray_menu.is_some();
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let (_, ink, secondary) = materials::frost_palette(&tokens);
        let showing_notifications = self.showing_notifications;
        let showing_sensors = self.showing_sensors;
        let showing_quick_controls = self.quick_controls.is_some();
        let showing_settings = self.settings.is_some();
        let showing_information = self.information.is_some();
        let showing_subpage = showing_notifications
            || showing_sensors
            || showing_quick_controls
            || showing_settings
            || showing_information
            || self.clipboard.is_some();
        let shell = self.shell.read(cx);
        let show_volume = Control::Volume.enabled(shell);
        let outputs: Vec<_> = if Control::Brightness.enabled(shell) {
            shell
                .output_router
                .outputs()
                .map(|output| output.name().to_owned())
                .collect()
        } else {
            Vec::new()
        };
        let sensor_panel = showing_sensors.then(|| Self::sensor_readings(&shell.sensors, &tokens));
        let showing_clipboard = self.clipboard.is_some();
        let content = div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|view, event: &gpui_kit::KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.as_str();
                    if key.eq_ignore_ascii_case("escape") {
                        view.close(cx);
                    } else if key.eq_ignore_ascii_case("tab") {
                        // Tab reaches every control of the menu and its pages.
                        if event.keystroke.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(icon(
                        if showing_notifications {
                            IconName::Bell
                        } else if showing_clipboard {
                            IconName::Clipboard
                        } else if showing_settings {
                            IconName::Settings
                        } else if showing_information {
                            IconName::Info
                        } else if showing_sensors {
                            IconName::Activity
                        } else {
                            IconName::Clock
                        },
                        ink,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(if showing_subpage { 17. } else { 22. }))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(if showing_settings {
                                "Settings".to_owned()
                            } else if showing_clipboard {
                                "Clipboard history".to_owned()
                            } else if showing_information {
                                "Information".to_owned()
                            } else if showing_quick_controls {
                                "Connections & power".to_owned()
                            } else if showing_sensors {
                                "System sensors".to_owned()
                            } else if showing_notifications {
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
                        .aria_label(if showing_subpage {
                            "Back to system controls".to_owned()
                        } else {
                            format!("Notifications, {unread} unread")
                        })
                        .child(icon(
                            if showing_subpage {
                                IconName::ArrowLeft
                            } else {
                                IconName::Bell
                            },
                            ink,
                        ))
                        .children((!showing_subpage && unread > 0).then(|| unread.to_string())),
                        cx,
                        move |view, bounds, window, cx| {
                            let origin = view.motion.local_origin(bounds.center());
                            if showing_subpage {
                                view.back_to_controls(window, cx);
                            } else {
                                view.showing_notifications = true;
                            }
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
            .when_some(self.settings.clone(), |menu, settings| {
                // Settings ends its pages in a droplet, whose two rings reach
                // further than a row's one. The clip keeps their room.
                let page = div().flex_1().min_h(px(0.)).overflow_hidden();
                menu.child(
                    controls::ring_room(page, controls::FocusShape::Droplet, &tokens)
                        .child(settings),
                )
            })
            .when_some(self.information.clone(), |menu, information| {
                menu.child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_hidden()
                        .child(information),
                )
            })
            .when_some(self.clipboard.clone(), |menu, clipboard| {
                // The page's entries and its button reach its edges, so the
                // clip keeps a focus ring's room around the page.
                let page = div().flex_1().min_h(px(0.)).overflow_hidden();
                menu.child(
                    controls::ring_room(page, controls::FocusShape::Rectangle, &tokens)
                        .child(clipboard),
                )
            })
            .when(showing_quick_controls, |menu| {
                menu.child(self.quick_controls(&tokens, cx))
            })
            .children(sensor_panel)
            .when(showing_notifications, |menu| {
                menu.child(self.notifications(&tokens, cx))
            })
            .when(!showing_subpage && showing_tray, |menu| {
                menu.child(self.tray_menu(&tokens, cx))
            })
            .when(!showing_subpage && !showing_tray, |menu| {
                let controls_page = div()
                    .id("system-controls-home")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3();
                let controls_page =
                    controls::ring_room(controls_page, controls::FocusShape::Rectangle, &tokens);
                let controls_page = controls::reveal_focus(controls_page, &self.scrolls.home)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(secondary)
                            .child(icon(IconName::Calendar, secondary))
                            .children(
                                self.shell
                                    .read(cx)
                                    .date(crate::services::shell_config::DateDisplay::Long),
                            ),
                    )
                    .children(show_volume.then(|| self.row(Control::Volume, None, &tokens, cx)))
                    .children(
                        outputs
                            .iter()
                            .map(|output| self.row(Control::Brightness, Some(output), &tokens, cx))
                            .collect::<Vec<_>>(),
                    )
                    .children(self.system_status(&tokens, cx))
                    .child(self.network_status(&tokens, cx))
                    .child(self.shortcuts_and_tray(&tokens, cx))
                    .children((show_volume || !outputs.is_empty()).then(|| {
                        div()
                            .text_color(secondary)
                            .text_size(px(12.))
                            .child("Scroll over a control to adjust it")
                    }));
                menu.child(controls_page)
            });
        let page_size = self.motion.content_size(window.viewport_size());
        let content = self.page_motion.page(window, &tokens, page_size, content);
        self.motion.panel(
            window,
            &tokens,
            emerge::frost_surface(&tokens, cx).child(content),
        )
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use gpui_kit::point;

    #[test]
    fn test_ui_system_menu_sensor_indicators_omit_missing_readings() -> Result<()> {
        // -- Setup & Fixtures
        let sample = crate::services::sensors::Sample {
            cpu: Some(5),
            cpu_temperature: Some(65.),
            memory: Some((1, 4)),
            ..Default::default()
        };

        // -- Exec & Check
        assert_eq!(
            sensor_indicators(&sample).collect::<Vec<_>>(),
            ["CPU 5% · 65°", "RAM 25%"]
        );
        assert_eq!(sensor_indicators(&Default::default()).count(), 0);

        Ok(())
    }

    #[test]
    fn test_ui_system_menu_push_uses_vertical_direction_and_accumulates_trackpad_pixels()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut scroll = ScrollSteps::default();
        let now = std::time::Instant::now();

        // -- Exec & Check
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

        Ok(())
    }
}

// endregion: --- Tests
