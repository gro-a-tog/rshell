//! The Hyprland top bar.
//!
//! The bar is one row: workspace chips, the focused window title, and the
//! status cluster. Meniscus assigns the material by attention. The bar chrome
//! is ambient glass because it only frames the work. The workspace chips are
//! utility glass because they are scanned and clicked. The focused workspace
//! is paper because it carries the selection.
//!
//! Every surface keeps its hierarchy in every fallback. Reduced transparency,
//! high contrast, and power saving change the fill and the edge, never the
//! layout or the actions.

use std::time::Duration;

use gpui_kit::{Context, FontWeight, IntoElement, div, prelude::*, px, rgba};

use crate::app::ShellApp;
use crate::domain::WorkspaceId;
use crate::services::state_sync::ConnectionStatus;
use crate::theme::{ControlState, MaterialType, Tokens, materials};

/// Height of the bar in logical pixels.
pub const BAR_HEIGHT: f32 = 36.0;

/// Maximum number of characters shown for the focused window title.
pub const MAX_TITLE_CHARS: usize = 60;

/// Corner radius of a workspace chip.
pub const CHIP_RADIUS: f32 = 8.0;

/// Height of a workspace chip. This is also the pointer hit target.
pub const CHIP_HEIGHT: f32 = 28.0;

/// Body text size.
pub const BODY_SIZE: f32 = 13.0;

/// One workspace chip in the strip.
struct Chip {
    id: WorkspaceId,
    label: String,
    focused: bool,
    failed: bool,
    windows: u32,
}

/// Render the bar.
pub fn render(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let tokens = shell.tokens().clone();
    let settings = shell.shell_config().shell.clone();
    let chips = workspace_chips(shell);
    let (title, app_id) = focused_window(shell);
    let status = shell.status().clone();
    let command_error = shell.command_error().map(str::to_owned);
    let time = shell.time().to_owned();
    let date = current_date(settings.date_display);
    let layout = shell
        .keyboard_layout()
        .filter(|_| settings.show_keyboard_layout)
        .map(str::to_owned);
    let volume = shell
        .device_state()
        .volumes()
        .next()
        .map(|v| v.effective_volume())
        .filter(|_| settings.show_volume);
    let osd = shell.osd_message().map(str::to_owned);
    let media = shell
        .device_state()
        .media_players()
        .next()
        .filter(|_| settings.show_media)
        .map(|player| {
            (
                player.player.clone(),
                player.title.clone(),
                player.artist.clone(),
                matches!(
                    player.status,
                    crate::services::device_state::PlaybackStatus::Playing
                ),
            )
        });
    let battery = shell
        .device_state()
        .battery()
        .filter(|_| settings.show_battery)
        .map(|b| (b.percentage, b.charging, b.time_remaining));

    div().size_full().child(
        div()
            .h(px(BAR_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .bg(materials::bar_background(&tokens))
            .border_b_1()
            .border_color(materials::bar_edge(&tokens))
            .child(render_workspaces(&chips, &tokens, cx))
            .child(render_title(title, app_id, &tokens))
            .child(render_overview_toggle(shell, cx))
            .child(if settings.show_brightness {
                render_brightness_control(shell, cx).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(if settings.show_dock {
                render_dock(shell, cx, settings.dock_max_items).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(if settings.show_launcher {
                render_launcher_button(shell, cx).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(if settings.show_tray {
                render_tray(shell, cx).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(if settings.show_volume {
                render_volume_control(shell, cx).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(render_notification_badge(shell, cx))
            .child(if settings.clipboard_history {
                render_clipboard_button(shell, cx).into_any_element()
            } else {
                div().into_any_element()
            })
            .child(render_diagnostics_button(shell, cx))
            .child(render_settings_button(shell, cx))
            .child(render_status(
                status,
                command_error,
                time,
                date,
                layout,
                volume,
                osd,
                battery,
                media,
                &tokens,
                cx,
            )),
    )
}

/// Build the workspace chips from the confirmed state.
fn workspace_chips(shell: &ShellApp) -> Vec<Chip> {
    let state = shell.state();
    let active = state.active_workspace();
    let failed = shell.failed_workspace();
    state
        .workspaces()
        .map(|workspace| {
            let id = workspace.id();
            let windows = state
                .windows()
                .filter(|window| window.workspace() == Some(id))
                .count() as u32;
            Chip {
                id,
                label: workspace
                    .name()
                    .map(|name| name.to_owned())
                    .unwrap_or_else(|| workspace.number().to_string()),
                focused: active == Some(id),
                failed: failed == Some(id),
                windows,
            }
        })
        .collect()
}

/// The focused window title and its application id.
fn focused_window(shell: &ShellApp) -> (Option<String>, Option<String>) {
    let state = shell.state();
    let Some(window) = state.focused_window().and_then(|id| state.window(id)) else {
        return (None, None);
    };
    let title = truncate_title(window.title());
    let app_id = window.app_id().map(|value| value.to_owned());
    (Some(title), app_id)
}

/// Render the workspace strip.
fn render_workspaces(
    chips: &[Chip],
    tokens: &Tokens,
    cx: &mut Context<ShellApp>,
) -> impl IntoElement {
    let mut strip = div().flex().items_center().gap_1();
    for chip in chips {
        strip = strip.child(render_chip(chip, tokens, cx));
    }
    strip
}

/// Render one workspace chip.
fn render_chip(chip: &Chip, tokens: &Tokens, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let kind = if chip.focused {
        MaterialType::Paper
    } else {
        MaterialType::Utility
    };
    let (bg, border, text) = materials::resolve_style(ControlState::Resting, kind, tokens);
    let (hover_bg, _, _) = materials::resolve_style(ControlState::Hovered, kind, tokens);
    let accent = materials::focus_color(tokens);
    let border = if chip.failed { Some(accent) } else { border };
    let id = chip.id;

    let on_click = cx.listener(move |shell, _, _, cx| {
        shell.request_workspace(id);
        cx.notify();
    });
    let on_key = cx.listener(move |shell, event: &gpui_kit::KeyDownEvent, _, cx| {
        let key = event.keystroke.key.as_str();
        if key == "enter" || key == " " || key == "space" {
            shell.request_workspace(id);
            cx.notify();
        }
    });

    let mut element = div()
        .id(("workspace", id.value()))
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .bg(bg)
        .text_color(text)
        .text_size(px(BODY_SIZE))
        .font_weight(if chip.focused {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .focus_visible(move |style| style.border_2().border_color(accent))
        .on_click(on_click)
        .on_key_down(on_key)
        .child(chip.label.clone());

    if let Some(border) = border {
        element = element.border_1().border_color(border);
    }
    if chip.failed {
        element = element.child(
            div()
                .text_color(materials::to_rgba(tokens.accent_ink))
                .text_size(px(BODY_SIZE))
                .child(" failed"),
        );
    }
    element
}

/// Render the focused window title.
fn render_title(
    title: Option<String>,
    app_id: Option<String>,
    tokens: &Tokens,
) -> impl IntoElement {
    let (ink, secondary) = materials::bar_inks(tokens);

    let mut cluster = div()
        .flex_1()
        .flex()
        .items_center()
        .gap_2()
        .overflow_hidden();
    if let Some(app_id) = app_id {
        cluster = cluster.child(
            div()
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .child(app_id),
        );
    }
    match title {
        Some(title) => {
            cluster = cluster.child(
                div()
                    .text_color(ink)
                    .text_size(px(BODY_SIZE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            );
        }
        None => {
            cluster = cluster.child(
                div()
                    .text_color(secondary)
                    .text_size(px(BODY_SIZE))
                    .child("No active window"),
            );
        }
    }
    cluster
}

/// Render the overview toggle button.
fn render_overview_toggle(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (ink, secondary) = materials::bar_inks(shell.tokens());
    let visible = shell.overview_visible();
    let (bg, _border, text) = if visible {
        (materials::focus_color(shell.tokens()), None, ink)
    } else {
        (rgba(0x00000000), Some(secondary), secondary)
    };

    let label = if visible { "Hide Overview" } else { "Overview" };

    let on_click = cx.listener(move |shell, _, _, cx| {
        shell.toggle_overview(cx);
        cx.notify();
    });

    div()
        .id("overview-toggle")
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .bg(bg)
        .text_color(text)
        .text_size(px(BODY_SIZE))
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
}

#[allow(unused_variables)]
/// Render the brightness control button.
fn render_brightness_control(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());
    let label = match (shell.brightness_level(), shell.brightness_error()) {
        (Some(pct), _) => format!("Bright {}%", pct),
        (None, Some(err)) => format!("Bright err: {}", err),
        (None, None) => "Bright N/A".to_owned(),
    };

    let on_up = cx.listener(move |shell, _, _, cx| {
        shell.adjust_brightness(10);
        cx.notify();
    });
    let on_down = cx.listener(move |shell, _, _, cx| {
        shell.adjust_brightness(-10);
        cx.notify();
    });

    div()
        .id("brightness-control")
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .gap_1()
        .bg(rgba(0x00000000))
        .text_color(secondary)
        .text_size(px(BODY_SIZE))
        .child(
            div()
                .id("bright-down")
                .cursor_pointer()
                .on_click(on_down)
                .child("-"),
        )
        .child(label)
        .child(
            div()
                .id("bright-up")
                .cursor_pointer()
                .on_click(on_up)
                .child("+"),
        )
}

/// Render the dock area with the running applications.
fn render_dock(shell: &ShellApp, cx: &mut Context<ShellApp>, max_items: u32) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());
    let apps: Vec<(String, String, usize)> = shell
        .dock_apps()
        .iter()
        .take(max_items as usize)
        .map(|app| (app.key.clone(), app.name.clone(), app.window_count()))
        .collect();

    let mut area = div().flex().items_center().gap_2();
    for (key, name, windows) in apps {
        let target = key.clone();
        let on_click = cx.listener(move |shell, _, _, cx| {
            shell.activate_dock_app(&target);
            cx.notify();
        });
        let label = if windows > 1 {
            format!("{name} ({windows})")
        } else {
            name
        };
        area = area.child(
            div()
                .id(format!("dock-item-{key}"))
                .px_1()
                .rounded(px(CHIP_RADIUS))
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .cursor_pointer()
                .on_click(on_click)
                .child(label),
        );
    }
    area
}

/// Render the application launcher button.
fn render_launcher_button(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());
    let on_click = cx.listener(move |shell, _, _, cx| {
        shell.toggle_launcher(cx);
        cx.notify();
    });

    div()
        .id("launcher-button")
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .bg(rgba(0x00000000))
        .text_color(secondary)
        .text_size(px(BODY_SIZE))
        .cursor_pointer()
        .on_click(on_click)
        .child("Apps")
}

/// Render the system tray area.
fn render_tray(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());
    let entries: Vec<(
        crate::services::tray_dock_state::TrayItemIdentity,
        Option<String>,
    )> = shell
        .tray_dock()
        .trays()
        .filter(|entry| entry.visible)
        .map(|entry| (entry.identity(), entry.title.clone()))
        .collect();

    let mut area = div().flex().items_center().gap_2();
    for (identity, title) in entries {
        let label = title.unwrap_or_else(|| identity.bus_name.clone());
        let target = identity.clone();
        let on_click = cx.listener(move |shell, _, _, cx| {
            shell.activate_tray_item(target.clone());
            cx.notify();
        });
        area = area.child(
            div()
                .id(format!(
                    "tray-item-{}-{}",
                    identity.bus_name, identity.object_path
                ))
                .px_1()
                .rounded(px(CHIP_RADIUS))
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .cursor_pointer()
                .on_click(on_click)
                .child(label),
        );
    }
    area
}

/// Render volume control buttons.
fn render_volume_control(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());
    let vol = shell
        .device_state()
        .volumes()
        .next()
        .map(|v| v.effective_volume())
        .unwrap_or(0);

    let on_up = cx.listener(move |shell, _, _, cx| {
        shell.adjust_volume(5);
        cx.notify();
    });
    let on_down = cx.listener(move |shell, _, _, cx| {
        shell.adjust_volume(-5);
        cx.notify();
    });

    div()
        .id("volume-control")
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .gap_1()
        .bg(rgba(0x00000000))
        .text_color(secondary)
        .text_size(px(BODY_SIZE))
        .child(
            div()
                .id("vol-down")
                .cursor_pointer()
                .on_click(on_down)
                .child("-"),
        )
        .child(format!("Vol {}%", vol))
        .child(
            div()
                .id("vol-up")
                .cursor_pointer()
                .on_click(on_up)
                .child("+"),
        )
}

/// Render the notification badge button.
fn render_notification_badge(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());
    let count = shell.notification_unread_count();

    let label = if count > 0 {
        format!("{} unread", count)
    } else {
        "Notifications".to_owned()
    };

    let on_click = cx.listener(move |shell, _, _, cx| {
        shell.toggle_notifications_panel(cx);
        cx.notify();
    });

    div()
        .id("notification-badge")
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .bg(rgba(0x00000000))
        .text_color(secondary)
        .text_size(px(BODY_SIZE))
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
}

/// Render the clipboard history button.
fn render_clipboard_button(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());
    let count = shell.clipboard_history().len();
    let label = match shell.clipboard_status() {
        crate::services::clipboard_history::ClipboardStatus::Unavailable(_) => {
            "Clipboard unavailable".to_owned()
        }
        crate::services::clipboard_history::ClipboardStatus::Starting => {
            "Clipboard starting".to_owned()
        }
        _ if count > 0 => format!("Clipboard {count}"),
        _ => "Clipboard".to_owned(),
    };

    let on_click = cx.listener(move |shell, _, _, cx| {
        shell.toggle_clipboard_history(cx);
        cx.notify();
    });

    div()
        .id("clipboard-button")
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .bg(rgba(0x00000000))
        .text_color(secondary)
        .text_size(px(BODY_SIZE))
        .cursor_pointer()
        .on_click(on_click)
        .child(label)
}

/// Render the diagnostics button.
fn render_diagnostics_button(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());
    let on_click = cx.listener(move |shell, _, _, cx| {
        shell.toggle_diagnostics(cx);
        cx.notify();
    });

    div()
        .id("diagnostics-button")
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .bg(rgba(0x00000000))
        .text_color(secondary)
        .text_size(px(BODY_SIZE))
        .cursor_pointer()
        .on_click(on_click)
        .child("Diagnostics")
}

/// Render the settings button.
fn render_settings_button(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    let (_ink, secondary) = materials::bar_inks(shell.tokens());

    let on_click = cx.listener(move |shell, _, _, cx| {
        shell.toggle_settings(cx);
        cx.notify();
    });

    div()
        .id("settings-button")
        .h(px(CHIP_HEIGHT))
        .px_2()
        .rounded(px(CHIP_RADIUS))
        .flex()
        .items_center()
        .bg(rgba(0x00000000))
        .text_color(secondary)
        .text_size(px(BODY_SIZE))
        .cursor_pointer()
        .on_click(on_click)
        .child("Settings")
}

/// Render the status cluster.
#[allow(clippy::too_many_arguments)]
fn render_status(
    status: ConnectionStatus,
    command_error: Option<String>,
    time: String,
    date: Option<String>,
    layout: Option<String>,
    volume: Option<u8>,
    osd: Option<String>,
    battery: Option<(u8, bool, Option<u64>)>,
    media: Option<(String, String, String, bool)>,
    tokens: &Tokens,
    cx: &mut Context<ShellApp>,
) -> impl IntoElement {
    let (ink, secondary) = materials::bar_inks(tokens);

    let mut cluster = div().flex().items_center().gap_2();
    if let Some(label) = status.label() {
        cluster = cluster.child(
            div()
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .child(label.to_owned()),
        );
    }
    if let Some(error) = command_error {
        cluster = cluster.child(
            div()
                .text_color(materials::to_rgba(tokens.accent_ink))
                .text_size(px(BODY_SIZE))
                .child(short_error(&error)),
        );
    }
    if let Some(date) = date {
        cluster = cluster.child(
            div()
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .child(date),
        );
    }
    if let Some(layout) = layout {
        let on_click = cx.listener(|shell, _, _, cx| {
            shell.next_keyboard_layout();
            cx.notify();
        });
        cluster = cluster.child(
            div()
                .id("keyboard-layout")
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .cursor_pointer()
                .on_click(on_click)
                .child(layout),
        );
    }
    if let Some(vol) = volume {
        cluster = cluster.child(
            div()
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .child(format!("Vol {}%", vol)),
        );
    }
    if let Some((percentage, charging, remaining)) = battery {
        let mut label = format!("{}%", percentage);
        if charging {
            label.push_str(" charging");
        } else if let Some(seconds) = remaining {
            label.push_str(&format!(" {}m", seconds / 60));
        }
        cluster = cluster.child(
            div()
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .child(label),
        );
    }
    if let Some((player, title, artist, playing)) = media {
        let label = if title.is_empty() {
            player.clone()
        } else if artist.is_empty() {
            title.clone()
        } else {
            format!("{} - {}", title, artist)
        };
        let action_label = if playing { "Pause" } else { "Play" };
        let player_name = player.clone();
        let on_click = cx.listener(move |shell, _, _, cx| {
            shell.media_action(
                player_name.clone(),
                crate::services::mpris::MediaAction::PlayPause,
            );
            cx.notify();
        });
        cluster = cluster.child(
            div()
                .id("media-control")
                .flex()
                .items_center()
                .gap_1()
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .child(
                    div()
                        .id("media-playpause")
                        .cursor_pointer()
                        .on_click(on_click)
                        .child(action_label),
                )
                .child(label),
        );
    }
    if let Some(osd) = osd {
        cluster = cluster.child(
            div()
                .text_color(ink)
                .text_size(px(BODY_SIZE))
                .font_weight(FontWeight::SEMIBOLD)
                .child(osd),
        );
    }
    cluster = cluster.child(div().text_color(ink).text_size(px(BODY_SIZE)).child(time));
    cluster
}

/// Keep a command error compact enough for a narrow output.
fn short_error(error: &str) -> String {
    const MAX_ERROR_CHARS: usize = 32;
    if error.chars().count() <= MAX_ERROR_CHARS {
        return error.to_owned();
    }
    error.chars().take(MAX_ERROR_CHARS - 1).collect::<String>() + "…"
}

/// Truncate a title to the maximum length, appending an ellipsis.
pub fn truncate_title(title: &str) -> String {
    if title.chars().count() <= MAX_TITLE_CHARS {
        title.to_owned()
    } else {
        title.chars().take(MAX_TITLE_CHARS - 1).collect::<String>() + "…"
    }
}

/// The current local time as `HH:MM`.
pub fn current_time() -> String {
    current_time_with(crate::services::shell_config::ClockFormat::TwentyFourHour)
}

/// The current local time in the requested format.
pub fn current_time_with(format: crate::services::shell_config::ClockFormat) -> String {
    match format {
        crate::services::shell_config::ClockFormat::TwentyFourHour => {
            chrono::Local::now().format("%H:%M").to_string()
        }
        crate::services::shell_config::ClockFormat::TwelveHour => {
            chrono::Local::now().format("%I:%M %p").to_string()
        }
    }
}

/// The current local date in the requested display mode.
pub fn current_date(display: crate::services::shell_config::DateDisplay) -> Option<String> {
    match display {
        crate::services::shell_config::DateDisplay::Hidden => None,
        crate::services::shell_config::DateDisplay::Short => {
            Some(chrono::Local::now().format("%a %b %d").to_string())
        }
        crate::services::shell_config::DateDisplay::Long => {
            Some(chrono::Local::now().format("%A, %B %d").to_string())
        }
    }
}

/// How long the clock waits before the next minute boundary.
pub fn seconds_until_next_minute() -> Duration {
    let now = chrono::Local::now();
    let seconds = now
        .format("%S")
        .to_string()
        .parse::<u64>()
        .unwrap_or(0)
        .min(59);
    seconds_until_next_minute_from_second(seconds)
}

/// Compute the delay from one second inside a minute to the next minute.
fn seconds_until_next_minute_from_second(second: u64) -> Duration {
    Duration::from_secs(60 - second.min(59))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_title_keeps_short_titles() {
        assert_eq!(truncate_title("Hello"), "Hello");
    }

    #[test]
    fn truncate_title_ellipsizes_long_titles() {
        let long = "a".repeat(70);
        let out = truncate_title(&long);
        assert_eq!(out.chars().count(), MAX_TITLE_CHARS);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn truncate_title_keeps_multibyte_text_intact() {
        let long = "é".repeat(70);
        let out = truncate_title(&long);
        assert_eq!(out.chars().count(), MAX_TITLE_CHARS);
    }

    #[test]
    fn clock_waits_at_most_one_minute() {
        let delay = seconds_until_next_minute();
        assert!(delay <= Duration::from_secs(60));
        assert!(delay >= Duration::from_secs(1));
    }

    #[test]
    fn the_clock_waits_across_a_minute_boundary() {
        assert_eq!(
            seconds_until_next_minute_from_second(0),
            Duration::from_secs(60)
        );
        assert_eq!(
            seconds_until_next_minute_from_second(59),
            Duration::from_secs(1)
        );
    }

    #[test]
    fn a_command_error_is_bounded() {
        let error = short_error(&"error ".repeat(10));
        assert_eq!(error.chars().count(), 32);
        assert!(error.ends_with('…'));
    }

    #[test]
    fn clock_text_has_two_parts() {
        let time = current_time();
        let parts: Vec<&str> = time.split(':').collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].len(), 2);
        assert_eq!(parts[1].len(), 2);
    }
}
