mod app;
// S03 plain-Rust state and coordination. Later milestones consume this API.
mod application;
mod capture;
mod domain;
mod error;
mod greeter;
mod layer_shell;
mod logging;
mod services;
// S05 Meniscus material tokens and motion. Consumed by S06+ views.
mod theme;
// S06 top bar and keyboard behavior. Depends on S01/S03/S04/S05.
mod top_bar;

use error::{Error, Failure, Result};

use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::QuitMode;
use log::{error, warn};

const SMOKE_TEST_DEFAULT_SECONDS: u64 = 3;

use std::sync::{Mutex, PoisonError};
static COMMAND_WORKER: Mutex<Option<(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>)>> =
    Mutex::new(None);

const LAYER_SHELL_TEST_DEFAULT_SECONDS: u64 = 60;
const CAPTURE_TEST_DEFAULT_SECONDS: u64 = 30;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RunMode {
    Normal,
    SmokeTest,
    LayerShellTest,
    CaptureTest,
    Greeter,
}

/// Resolve a system font alias through Fontconfig, when available.
fn system_font(alias: &str) -> Option<String> {
    let output = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", alias])
        .output()
        .ok()?;
    let family = String::from_utf8(output.stdout).ok()?;
    (output.status.success() && !family.is_empty()).then_some(family)
}

/// Whether the emoji fallback family can be used: it is installed, or
/// `font_file` holds it and was loaded.
fn load_emoji_fallback(
    text_system: &gpui_kit::TextSystem,
    installed: &[String],
    font_file: Option<&std::path::Path>,
) -> bool {
    if installed
        .iter()
        .any(|family| family == theme::materials::EMOJI_FONT_FAMILY)
    {
        return true;
    }
    let Some(path) = font_file else {
        return false;
    };
    let result = std::fs::read(path)
        .map_err(crate::Error::from)
        .and_then(|font| {
            text_system
                .add_fonts(vec![font.into()])
                .map_err(|error| crate::Error::custom(error.to_string()))
        });
    if let Err(error) = result {
        log::warn!("could not load the emoji font: {error}");
        return false;
    }
    true
}

#[expect(
    clippy::disallowed_macros,
    reason = "main prints command-line usage errors, command replies, and test-mode results"
)]
fn main() {
    logging::init();

    let mut mode = RunMode::Normal;
    let mut smoke_test_seconds = SMOKE_TEST_DEFAULT_SECONDS;
    let mut layer_shell_test_seconds = LAYER_SHELL_TEST_DEFAULT_SECONDS;
    let mut capture_test_seconds = CAPTURE_TEST_DEFAULT_SECONDS;
    let mut capture_target_app_id = None;
    let mut greeter = None;
    let mut args = std::env::args().skip(1);

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--smoke-test" => mode = RunMode::SmokeTest,
            "--layer-shell-test" => mode = RunMode::LayerShellTest,
            "--capture-test" => mode = RunMode::CaptureTest,
            "--greeter" => {
                match greeter::Config::from_args(args) {
                    Ok(config) => greeter = Some(config),
                    Err(error) => {
                        eprintln!("rshell: {error}");
                        std::process::exit(2);
                    }
                }
                mode = RunMode::Greeter;
                break;
            }
            "--smoke-test-seconds" => {
                let value = args.next().unwrap_or_else(|| {
                    eprintln!("--smoke-test-seconds requires a value");
                    std::process::exit(2);
                });
                smoke_test_seconds = value.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --smoke-test-seconds value: {value}");
                    std::process::exit(2);
                });
            }
            "--layer-shell-test-seconds" => {
                let value = args.next().unwrap_or_else(|| {
                    eprintln!("--layer-shell-test-seconds requires a value");
                    std::process::exit(2);
                });
                layer_shell_test_seconds = value.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --layer-shell-test-seconds value: {value}");
                    std::process::exit(2);
                });
            }
            "--capture-test-seconds" => {
                let value = args.next().unwrap_or_else(|| {
                    eprintln!("--capture-test-seconds requires a value");
                    std::process::exit(2);
                });
                capture_test_seconds = value.parse().unwrap_or_else(|_| {
                    eprintln!("invalid --capture-test-seconds value: {value}");
                    std::process::exit(2);
                });
            }
            "--capture-app-id" => {
                capture_target_app_id = Some(args.next().unwrap_or_else(|| {
                    eprintln!("--capture-app-id requires a value");
                    std::process::exit(2);
                }));
            }
            _ => {}
        }
    }

    // CLI commands: exit before GPUI starts.
    let args_vec: Vec<String> = std::env::args().skip(1).collect();
    if args_vec.len() == 1 && matches!(args_vec[0].as_str(), "ping" | "settings" | "launcher") {
        let cmd = args_vec[0].as_str();
        let msg = services::command_server::CommandMessage::new(1, cmd.as_bytes());
        match services::command_server::connect_and_send(&msg) {
            Ok(resp) => {
                if resp.payload.starts_with(b"error:") {
                    eprintln!("rshell: {}", String::from_utf8_lossy(&resp.payload));
                    std::process::exit(1);
                }
                print!("{}", String::from_utf8_lossy(&resp.payload));
                if !resp.payload.ends_with(b"\n") {
                    println!();
                }
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("rshell: command failed: {e}");
                std::process::exit(1);
            }
        }
    }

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
                let open_mode = move |cx: &mut gpui_kit::App, clock, tokens: Option<theme::Tokens>| match mode {
                    RunMode::Greeter => {
                        if let Some(config) = greeter
                            && let Err(error) = greeter::open(config, clock, tokens.unwrap_or_default(), cx)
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
                            .name("rshell-command-socket".into())
                            .spawn(move || {
                                match services::command_server::CommandServer::bind() {
                                    Ok(server) => {
                                        if let Err(error) = server.serve(&cmd_tx, shutdown_rx) {
                                            warn!("the command socket stopped: {error}");
                                        }
                                    }
                                    Err(error) => {
                                        warn!("failed to open the command socket: {error}");
                                    }
                                }
                            });
                        // Without the worker the command channel closes, as it
                        // does when the socket cannot bind.
                        match worker {
                            Ok(handle) => {
                                *COMMAND_WORKER.lock().unwrap_or_else(PoisonError::into_inner) =
                                    Some((shutdown_tx, handle));
                            }
                            Err(error) => {
                                error!("failed to start the command socket thread: {error}");
                            }
                        }
                        app::open_shell(cx, cmd_rx);
                    }
                    RunMode::SmokeTest => app::open_smoke_window(cx, smoke_test_seconds),
                    RunMode::LayerShellTest => {
                        match layer_shell::open(cx) {
                            Ok(()) => {
                                eprintln!(
                                    "rshell layer-shell test: harness opened; timeout={layer_shell_test_seconds}s"
                                );
                                cx.spawn(async move |cx| {
                                    cx.background_executor()
                                        .timer(Duration::from_secs(layer_shell_test_seconds))
                                        .await;
                                    eprintln!("rshell layer-shell test: requesting shutdown");
                                    cx.update(|cx| cx.quit());
                                })
                                .detach();
                            }
                            Err(error) => {
                                eprintln!("rshell layer-shell test: {error}");
                                layer_shell_failed.set(true);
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
                    RunMode::CaptureTest => {
                        let options = capture::CaptureOptions {
                            target_app_id: capture_target_app_id,
                            target_address: None,
                        };
                        match capture::open(
                            cx,
                            options,
                            Arc::clone(&capture_failed),
                            Arc::clone(&capture_received_frame),
                        ) {
                            Ok(_) => {
                                eprintln!(
                                    "rshell capture test: harness opened; timeout={capture_test_seconds}s"
                                );
                                cx.spawn(async move |cx| {
                                    cx.background_executor()
                                        .timer(Duration::from_secs(capture_test_seconds))
                                        .await;
                                    eprintln!("rshell capture test: requesting shutdown");
                                    cx.update(|cx| cx.quit());
                                })
                                .detach();
                            }
                            Err(error) => {
                                eprintln!("rshell capture test: {error}");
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
                            let ui_font = system_font("system-ui").or_else(|| system_font("sans-serif"));
                            let mono_font = system_font("monospace");
                            let installed = text_system.all_font_names();
                            let font_file = std::env::var_os("RSHELL_EMOJI_FONT");
                            let emoji = load_emoji_fallback(
                                &text_system,
                                &installed,
                                font_file.as_deref().map(std::path::Path::new),
                            );
                            // The greeter has no shell to take its tokens from.
                            let tokens = (mode == RunMode::Greeter).then(greeter::load_tokens);
                            (ui_font, mono_font, installed, emoji, chrono::Local::now(), tokens)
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
                }).detach();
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

    if layer_shell_failed.get() || greeter_failed.get() {
        std::process::exit(1);
    }

    if mode == RunMode::CaptureTest
        && (capture_failed.load(Ordering::Acquire)
            || !capture_received_frame.load(Ordering::Acquire))
    {
        eprintln!("rshell capture test: no verified live frame was received");
        std::process::exit(1);
    }

    if mode == RunMode::SmokeTest {
        eprintln!("rshell smoke test: application returned normally");
    }
}
