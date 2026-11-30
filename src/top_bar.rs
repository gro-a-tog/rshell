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

use gpui_kit::assets::IconName;
use gpui_kit::{
    Animation, AnimationExt, Context, Div, FontWeight, IntoElement, SharedString, TextRun, Window,
    div, font, prelude::*, px,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::app::emerge;
use crate::app::{ShellApp, system_menu};
use crate::domain::WorkspaceId;
use crate::services::state_sync::ConnectionStatus;
use crate::theme::{ControlState, MaterialType, Tokens, materials};
use system_menu::icon;

/// Height of the bar in logical pixels.
pub const BAR_HEIGHT: f32 = 36.0;

/// Maximum number of characters shown for the focused window title.
pub const MAX_TITLE_CHARS: usize = 60;

const MAX_MEDIA_CHARS: usize = 24;
const MEDIA_SCROLL_PAUSE: Duration = Duration::from_millis(1500);
const MEDIA_SCROLL_SPEED: f32 = 36.0;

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
}

/// Render the bar.
pub fn render(
    shell: &ShellApp,
    window: &mut Window,
    cx: &mut Context<ShellApp>,
) -> impl IntoElement {
    let tokens = shell.tokens().clone();
    let settings = shell.shell_config().shell.clone();
    let chips = workspace_chips(shell);
    let (title, app_name) = focused_window(shell);
    let status = shell.status().clone();
    let command_error = shell.command_error().cloned();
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

    div()
        .size_full()
        .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
        .font_features(materials::tabular_numbers())
        .child(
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
                .child(render_title(title, app_name, &tokens))
                .children(
                    settings
                        .show_launcher
                        .then(|| render_launcher_button(shell, cx)),
                )
                .child(render_status(
                    status,
                    command_error,
                    osd,
                    media,
                    &tokens,
                    window,
                    cx,
                ))
                .child(system_menu::render_sensor_trigger(shell, cx))
                .child(system_menu::render_trigger(shell, cx)),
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
            Chip {
                id,
                label: workspace
                    .name()
                    .map(|name| name.to_owned())
                    .unwrap_or_else(|| workspace.number().to_string()),
                focused: active == Some(id),
                failed: failed == Some(id),
            }
        })
        .collect()
}

/// The focused window title and its application display name.
fn focused_window(shell: &ShellApp) -> (Option<String>, Option<String>) {
    let state = shell.state();
    let Some(window) = state
        .focused_window()
        .and_then(|id| state.window(id))
        .filter(|window| window.workspace() == state.active_workspace())
    else {
        return (None, None);
    };
    let title = truncate_title(window.title());
    let app_name = window
        .app_id()
        .map(|value| shell.app_catalog().display_name_for_class(value))
        .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case(&title));
    (Some(title), app_name)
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
    app_name: Option<String>,
    tokens: &Tokens,
) -> impl IntoElement {
    let (ink, secondary) = materials::bar_inks(tokens);

    let mut cluster = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .items_center()
        .gap_2()
        .overflow_hidden();
    if let Some(app_name) = app_name {
        cluster = cluster.child(
            div()
                .text_color(secondary)
                .text_size(px(BODY_SIZE))
                .child(app_name),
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

/// Render the application launcher button.
fn render_launcher_button(shell: &ShellApp, cx: &mut Context<ShellApp>) -> impl IntoElement {
    emerge::bar_trigger(
        "launcher-button-fade",
        materials::control("launcher-button", shell.tokens(), ControlState::Resting)
            .aria_label("Apps")
            .when(!shell.launcher_visible(), |button| {
                crate::app::bar_tooltip::attach(button, "apps", "Apps".into(), cx)
            })
            .child(icon(
                IconName::Grid2x2,
                materials::bar_inks(shell.tokens()).0,
            )),
        shell.launcher_visible(),
        shell.tokens(),
        cx,
        |shell, bounds, window, cx| {
            shell.toggle_launcher(
                emerge::OverlayAnchor::from_bar(bounds, window, cx, shell),
                cx,
            );
            cx.notify();
        },
    )
}

fn media_prefix_end(label: &str) -> Option<usize> {
    label
        .grapheme_indices(true)
        .nth(MAX_MEDIA_CHARS)
        .map(|(index, _)| index)
}

fn media_scroll_progress(elapsed: f32, scroll_seconds: f32) -> f32 {
    ((elapsed - MEDIA_SCROLL_PAUSE.as_secs_f32()) / scroll_seconds).clamp(0.0, 1.0)
}

fn render_media_label(
    label: String,
    reduced_motion: bool,
    window: &Window,
    cx: &Context<ShellApp>,
) -> Div {
    let label = label.replace(['\n', '\r'], " ");
    let viewport = div().whitespace_nowrap().overflow_hidden();
    let Some(prefix_end) = media_prefix_end(&label) else {
        return viewport.child(label);
    };
    if reduced_motion {
        return viewport.child(label[..prefix_end].to_owned());
    }

    let mut font = font(gpui_kit::component::Theme::global(cx).font_family.clone());
    font.features = materials::tabular_numbers();
    let measure = |text: SharedString| {
        let len = text.len();
        window
            .text_system()
            .shape_line(
                text,
                px(BODY_SIZE),
                &[TextRun {
                    len,
                    font: font.clone(),
                    color: Default::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            )
            .width()
    };
    let viewport_width = measure(label[..prefix_end].to_owned().into());
    let label = SharedString::from(label);
    let label_width = measure(label.clone());
    let distance = label_width - viewport_width;
    if distance <= px(0.0) {
        return viewport.child(label);
    }
    let scroll_seconds = f32::from(distance) / MEDIA_SCROLL_SPEED;
    let cycle = MEDIA_SCROLL_PAUSE + Duration::from_secs_f32(scroll_seconds);
    let animation = Animation::new(cycle)
        .repeat()
        .with_max_fps(30.0)
        .with_easing(move |phase| {
            media_scroll_progress(phase * cycle.as_secs_f32(), scroll_seconds)
        });

    viewport.w(viewport_width).flex_shrink_0().child(
        div()
            .relative()
            .w(label_width)
            .child(label.clone())
            .with_animation(label, animation, move |text, progress| {
                text.left(-(distance * progress))
            }),
    )
}

/// Render the status cluster.
fn render_status(
    status: ConnectionStatus,
    command_error: Option<crate::Failure>,
    osd: Option<String>,
    media: Option<(String, String, String, bool)>,
    tokens: &Tokens,
    window: &Window,
    cx: &mut Context<ShellApp>,
) -> impl IntoElement {
    let (ink, secondary) = materials::bar_inks(tokens);

    let mut cluster = div()
        .min_w(px(0.))
        .overflow_hidden()
        .flex()
        .items_center()
        .gap_2();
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
                .child(short_error(&error.to_string())),
        );
    }
    if let Some((player, title, artist, playing)) = media {
        let label = if title.is_empty() {
            player.clone()
        } else if artist.is_empty() {
            title.clone()
        } else {
            format!("{title} - {artist}")
        };
        let action_label = if playing { "Pause" } else { "Play" };
        let player_name = player.clone();
        let on_click = cx.listener(move |shell, _, _, cx| {
            shell.media_play_pause(player_name.clone());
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
                        .aria_label(action_label)
                        .child(icon(
                            if playing {
                                IconName::Pause
                            } else {
                                IconName::Play
                            },
                            ink,
                        )),
                )
                .child(render_media_label(
                    label,
                    tokens.preferences.reduced_motion,
                    window,
                    cx,
                )),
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

pub fn format_time(
    now: chrono::DateTime<chrono::Local>,
    format: crate::services::shell_config::ClockFormat,
) -> String {
    let pattern = match format {
        crate::services::shell_config::ClockFormat::TwentyFourHour => "%H:%M",
        crate::services::shell_config::ClockFormat::TwelveHour => "%I:%M %p",
    };
    now.format(pattern).to_string()
}

pub fn format_date(
    now: chrono::DateTime<chrono::Local>,
    display: crate::services::shell_config::DateDisplay,
) -> Option<String> {
    let pattern = match display {
        crate::services::shell_config::DateDisplay::Hidden => return None,
        crate::services::shell_config::DateDisplay::Short => "%a %b %d",
        crate::services::shell_config::DateDisplay::Long => "%A, %B %d",
    };
    Some(now.format(pattern).to_string())
}

/// Wait for the next minute and sample local time on the background executor.
pub async fn sample_next_minute(
    clock: chrono::DateTime<chrono::Local>,
    executor: &gpui_kit::BackgroundExecutor,
) -> chrono::DateTime<chrono::Local> {
    executor.timer(seconds_until_next_minute(clock)).await;
    executor.spawn(async { chrono::Local::now() }).await
}

/// How long the clock waits before the next minute boundary.
fn seconds_until_next_minute(now: chrono::DateTime<chrono::Local>) -> Duration {
    use chrono::Timelike;
    seconds_until_next_minute_from_second(u64::from(now.second()))
}

/// Compute the delay from one second inside a minute to the next minute.
fn seconds_until_next_minute_from_second(second: u64) -> Duration {
    Duration::from_secs(60 - second.min(59))
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_top_bar_media_prefix_end_counts_visible_characters() -> Result<()> {
        // -- Setup & Fixtures
        let prefix = "e\u{301}".repeat(MAX_MEDIA_CHARS);

        // -- Exec & Check
        assert_eq!(media_prefix_end(&prefix), None);
        assert_eq!(media_prefix_end(&format!("{prefix}x")), Some(prefix.len()));

        Ok(())
    }

    #[test]
    fn test_top_bar_media_scroll_progress_holds_at_start_then_moves_linearly() -> Result<()> {
        // -- Exec & Check
        assert_eq!(media_scroll_progress(0.0, 2.0), 0.0);
        assert_eq!(media_scroll_progress(1.5, 2.0), 0.0);
        assert_eq!(media_scroll_progress(2.5, 2.0), 0.5);
        assert_eq!(media_scroll_progress(3.5, 2.0), 1.0);

        Ok(())
    }

    #[test]
    fn test_top_bar_truncate_title_keeps_short_titles() -> Result<()> {
        // -- Exec & Check
        assert_eq!(truncate_title("Hello"), "Hello");

        Ok(())
    }

    #[test]
    fn test_top_bar_truncate_title_ellipsizes_long_titles() -> Result<()> {
        // -- Setup & Fixtures
        let long = "a".repeat(70);

        // -- Exec
        let out = truncate_title(&long);

        // -- Check
        assert_eq!(out.chars().count(), MAX_TITLE_CHARS);
        assert!(out.ends_with('…'));

        Ok(())
    }

    #[test]
    fn test_top_bar_truncate_title_keeps_multibyte_text_intact() -> Result<()> {
        // -- Setup & Fixtures
        let long = "é".repeat(70);

        // -- Exec
        let out = truncate_title(&long);

        // -- Check
        assert_eq!(out.chars().count(), MAX_TITLE_CHARS);

        Ok(())
    }

    #[test]
    fn test_top_bar_seconds_until_next_minute_waits_at_most_one_minute() -> Result<()> {
        // -- Exec
        let delay = seconds_until_next_minute(chrono::Local::now());

        // -- Check
        assert!(delay <= Duration::from_secs(60));
        assert!(delay >= Duration::from_secs(1));

        Ok(())
    }

    #[test]
    fn test_top_bar_seconds_until_next_minute_from_second_crosses_minute_boundary() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            seconds_until_next_minute_from_second(0),
            Duration::from_secs(60)
        );
        assert_eq!(
            seconds_until_next_minute_from_second(59),
            Duration::from_secs(1)
        );

        Ok(())
    }

    #[test]
    fn test_top_bar_short_error_is_bounded() -> Result<()> {
        // -- Exec
        let error = short_error(&"error ".repeat(10));

        // -- Check
        assert_eq!(error.chars().count(), 32);
        assert!(error.ends_with('…'));

        Ok(())
    }

    #[test]
    fn test_top_bar_format_time_has_two_parts() -> Result<()> {
        // -- Exec
        let time = format_time(chrono::Local::now(), Default::default());

        // -- Check
        let parts: Vec<&str> = time.split(':').collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].len(), 2);
        assert_eq!(parts[1].len(), 2);

        Ok(())
    }
}

// endregion: --- Tests
