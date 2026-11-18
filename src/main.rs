mod app;
mod layer_shell;

use std::{cell::Cell, rc::Rc, time::Duration};

const SMOKE_TEST_DELAY: Duration = Duration::from_secs(3);
const LAYER_SHELL_TEST_DEFAULT_SECONDS: u64 = 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RunMode {
    Normal,
    SmokeTest,
    LayerShellTest,
}

fn main() {
    let mut mode = RunMode::Normal;
    let mut layer_shell_test_seconds = LAYER_SHELL_TEST_DEFAULT_SECONDS;
    let mut args = std::env::args().skip(1);

    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--smoke-test" => mode = RunMode::SmokeTest,
            "--layer-shell-test" => mode = RunMode::LayerShellTest,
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
            _ => {}
        }
    }

    let layer_shell_failed = Rc::new(Cell::new(false));

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run({
            let layer_shell_failed = layer_shell_failed.clone();
            move |cx| {
                gpui_kit::init(cx);

                match mode {
                    RunMode::Normal => app::open_shell(cx),
                    RunMode::SmokeTest => {
                        app::open_shell(cx);
                        eprintln!("rshell smoke test: window opened");
                        cx.spawn(async move |cx| {
                            cx.background_executor().timer(SMOKE_TEST_DELAY).await;
                            eprintln!("rshell smoke test: requesting shutdown");
                            cx.update(|cx| cx.quit());
                        })
                        .detach();
                    }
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
                }
            }
        });

    if layer_shell_failed.get() {
        std::process::exit(1);
    }

    if mode == RunMode::SmokeTest {
        eprintln!("rshell smoke test: application returned normally");
    }
}
