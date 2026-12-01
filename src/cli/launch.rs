//! Starts GPUI, loads the fonts, and opens what the run mode asks for.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::QuitMode;
use log::{error, warn};

use super::{
    args::{Args, RunMode},
    print,
};
use crate::ui::{greeter, harness, shell};
use crate::{capture, services, theme};

static COMMAND_WORKER: Mutex<Option<(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>)>> =
    Mutex::new(None);

/// What the run modes reported by the time GPUI quit.
pub(super) struct Outcome {
    pub layer_shell_failed: bool,
    pub greeter_failed: bool,
    pub capture_failed: bool,
    pub capture_received_frame: bool,
}

/// Runs GPUI in the mode `args` chose, and returns once it has quit and the
/// command socket worker has stopped.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn launch(args: Args) -> Outcome {
    let Args {
        mode,
        smoke_test_seconds,
        layer_shell_test_seconds,
        capture_test_seconds,
        capture_target_app_id,
        greeter,
        ..
    } = args;

    let layer_shell_failed = Rc::new(Cell::new(false));
    let greeter_failed = Rc::new(Cell::new(false));
    let capture_failed = Arc::new(AtomicBool::new(false));
    let capture_received_frame = Arc::new(AtomicBool::new(false));

    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(gpui_kit::assets::AllAssets)
        .run({
            let layer_shell_failed = layer_shell_failed.clone();
            let greeter_failed = greeter_failed.clone();
            let capture_failed = Arc::clone(&capture_failed);
            let capture_received_frame = Arc::clone(&capture_received_frame);
            move |cx| {
                gpui_kit::init(cx);
                // Meniscus uses light materials, including the GPUI text editors.
                gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Light, None, cx);
                let open_mode =
                    move |cx: &mut gpui_kit::App, clock, tokens: Option<theme::Tokens>| match mode {
                        RunMode::Greeter => {
                            if let Some(config) = greeter
                                && let Err(error) =
                                    greeter::open(config, clock, tokens.unwrap_or_default(), cx)
                            {
                                error!("greeter: {error}");
                                greeter_failed.set(true);
                                cx.quit();
                            }
                        }
                        RunMode::Normal => {
                            // Own the shutdown sender and worker join handle before
                            // asynchronous binding begins, so an immediate exit still
                            // joins the worker.
                            let (cmd_tx, cmd_rx) = async_channel::bounded(1);
                            let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();
                            let worker = std::thread::Builder::new()
                                .name(services::thread_name::COMMAND_SOCKET.into())
                                .spawn(move || {
                                    // While another rshell owns the socket, the worker
                                    // waits for it here and keeps the command channel
                                    // open.
                                    match services::command_server::CommandServer::bind_when_free(
                                        &shutdown_rx,
                                    ) {
                                        Ok(Some(server)) => {
                                            if let Err(error) = server.serve(&cmd_tx, shutdown_rx) {
                                                warn!("the command socket stopped: {error}");
                                            }
                                        }
                                        // The shell quit before the socket was free.
                                        Ok(None) => {}
                                        Err(error) => {
                                            warn!("failed to open the command socket: {error}");
                                        }
                                    }
                                });
                            // Without the worker the command channel closes, as it
                            // does when the socket cannot bind.
                            match worker {
                                Ok(handle) => {
                                    *COMMAND_WORKER
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner) =
                                        Some((shutdown_tx, handle));
                                }
                                Err(error) => {
                                    error!("failed to start the command socket thread: {error}");
                                }
                            }
                            shell::open_shell(cx, cmd_rx);
                        }
                        RunMode::SmokeTest => harness::open_smoke_window(cx, smoke_test_seconds),
                        RunMode::LayerShellTest => match harness::layer_shell::open(cx) {
                            Ok(()) => {
                                print::layer_shell_test_opened(layer_shell_test_seconds);
                                cx.spawn(async move |cx| {
                                    cx.background_executor()
                                        .timer(Duration::from_secs(layer_shell_test_seconds))
                                        .await;
                                    print::layer_shell_test_requesting_shutdown();
                                    cx.update(|cx| cx.quit());
                                })
                                .detach();
                            }
                            Err(error) => {
                                print::layer_shell_test_failed(&error);
                                layer_shell_failed.set(true);
                                cx.spawn(async move |cx| {
                                    cx.background_executor()
                                        .timer(Duration::from_millis(100))
                                        .await;
                                    cx.update(|cx| cx.quit());
                                })
                                .detach();
                            }
                        },
                        RunMode::CaptureTest => {
                            let options = capture::CaptureOptions {
                                target_app_id: capture_target_app_id,
                                target_address: None,
                            };
                            match harness::capture_test::open(
                                cx,
                                options,
                                Arc::clone(&capture_failed),
                                Arc::clone(&capture_received_frame),
                            ) {
                                Ok(_) => {
                                    print::capture_test_opened(capture_test_seconds);
                                    cx.spawn(async move |cx| {
                                        cx.background_executor()
                                            .timer(Duration::from_secs(capture_test_seconds))
                                            .await;
                                        print::capture_test_requesting_shutdown();
                                        cx.update(|cx| cx.quit());
                                    })
                                    .detach();
                                }
                                Err(error) => {
                                    print::capture_test_failed(&error);
                                    capture_failed.store(true, Ordering::Release);
                                    cx.spawn(async move |cx| {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(100))
                                            .await;
                                        cx.update(|cx| cx.quit());
                                    })
                                    .detach();
                                }
                            }
                        }
                    };
                let text_system = Arc::clone(cx.text_system());
                cx.spawn(async move |cx| {
                    let (ui_font, mono_font, installed, emoji, clock, tokens) = cx
                        .background_executor()
                        .spawn(async move {
                            let ui_font =
                                system_font("system-ui").or_else(|| system_font("sans-serif"));
                            let mono_font = system_font("monospace");
                            let installed = text_system.all_font_names();
                            let font_file = std::env::var_os("RSHELL_EMOJI_FONT")
                                .map(std::path::PathBuf::from)
                                .or_else(|| system_font_file(theme::materials::EMOJI_FONT_FAMILY));
                            let emoji =
                                load_emoji_fallback(&text_system, &installed, font_file.as_deref());
                            // The greeter has no shell to take its tokens from.
                            let tokens = (mode == RunMode::Greeter).then(greeter::load_tokens);
                            (
                                ui_font,
                                mono_font,
                                installed,
                                emoji,
                                chrono::Local::now(),
                                tokens,
                            )
                        })
                        .await;
                    cx.update(move |cx| {
                        gpui_kit::component::Theme::update(cx, |theme| {
                            if let Some(font) = ui_font.filter(|font| installed.contains(font)) {
                                theme.font_family = font.into();
                            }
                            if let Some(font) = mono_font.filter(|font| installed.contains(font)) {
                                theme.mono_font_family = font.into();
                            }
                        });
                        if emoji {
                            cx.set_global(theme::materials::EmojiFallback);
                        }
                        open_mode(cx, clock, tokens);
                    });
                })
                .detach();
            }
        });

    let command_worker = COMMAND_WORKER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some((tx, handle)) = command_worker {
        let _ = tx.send(());
        let _ = handle.join();
    }

    Outcome {
        layer_shell_failed: layer_shell_failed.get(),
        greeter_failed: greeter_failed.get(),
        capture_failed: capture_failed.load(Ordering::Acquire),
        capture_received_frame: capture_received_frame.load(Ordering::Acquire),
    }
}

/// Whether the emoji fallback family can be used: the fallback copy of
/// `font_file` was loaded, or the family is installed.
///
/// Only the copy draws every emoji in colour (`theme::emoji_font`). With the
/// installed family alone, the text system picks the emoji font in its own
/// order, after any monochrome font that has the emoji.
///
/// A `font_file` that cannot be copied is logged once and then counts as
/// absent: one that is not a regular file, is larger than
/// `theme::emoji_font::MAX_FILE_LEN`, or holds a font the copy rejects.
pub(crate) fn load_emoji_fallback(
    text_system: &gpui_kit::TextSystem,
    installed: &[String],
    font_file: Option<&std::path::Path>,
) -> bool {
    let installed = installed
        .iter()
        .any(|family| family == theme::materials::EMOJI_FONT_FAMILY);
    let Some(path) = font_file else {
        if installed {
            log::warn!("could not find the emoji font's file, so some emoji draw in monochrome");
        }
        return installed;
    };
    let result = theme::emoji_font::fallback_copy_of_file(path).and_then(|font| {
        text_system
            .add_fonts(vec![font.into()])
            .map_err(|error| crate::Error::custom(error.to_string()))
    });
    if let Err(error) = result {
        log::warn!("could not load the emoji font: {error}");
        return installed;
    }
    true
}

// region:    --- Support

/// Resolve a system font alias through Fontconfig, when available.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn system_font(alias: &str) -> Option<String> {
    let output = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", alias])
        .output()
        .ok()?;
    let family = String::from_utf8(output.stdout).ok()?;
    (output.status.success() && !family.is_empty()).then_some(family)
}

/// Find the file of an installed font family through Fontconfig, when
/// available.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn system_font_file(family: &str) -> Option<std::path::PathBuf> {
    let output = std::process::Command::new("fc-list")
        .args(["-f", "%{file}\n", &format!(":family={family}")])
        .output()
        .ok()?;
    let files = String::from_utf8(output.stdout).ok()?;
    let file = files.lines().next()?;
    (output.status.success() && !file.is_empty()).then(|| file.into())
}

// endregion: --- Support
