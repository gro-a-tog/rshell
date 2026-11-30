//! The `--smoke-test` window.

use std::time::Duration;

use gpui_kit::{App, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::services::session::{Session, SessionConfig};
use crate::ui::shell::{ShellApp, StartupRuntimes, StartupSettings};

/// Open the ordinary window. This is the smoke path.
#[expect(
    clippy::disallowed_macros,
    reason = "--smoke-test prints its result for the person or script running it"
)]
pub fn open_smoke_window(cx: &mut App, seconds: u64) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(960.), px(120.)), cx)),
        titlebar: Some(gpui_kit::TitlebarOptions {
            title: Some("rshell".into()),
            ..Default::default()
        }),
        app_id: Some("rshell-smoke".to_owned()),
        ..Default::default()
    };

    cx.spawn(async move |cx| {
        let startup = cx
            .background_executor()
            .spawn(async { StartupSettings::load() })
            .await;
        let session = match Session::start(SessionConfig::from_env()) {
            Ok(session) => session,
            Err(error) => {
                eprintln!("failed to start the Hyprland session: {error}");
                std::process::exit(1);
            }
        };
        let runtimes = match StartupRuntimes::start(&startup) {
            Ok(runtimes) => runtimes,
            Err(error) => {
                eprintln!("failed to start the shell runtimes: {error}");
                std::process::exit(1);
            }
        };
        cx.update(|cx| {
            if let Err(error) = gpui_kit::open_window(options, cx, |_, cx| {
                cx.new(|cx| ShellApp::new(cx, startup, session, runtimes))
            }) {
                eprintln!("failed to open rshell window: {error:#}");
                std::process::exit(1);
            }
        });
        eprintln!("rshell smoke test: window opened");
        cx.background_executor()
            .timer(Duration::from_secs(seconds))
            .await;
        eprintln!("rshell smoke test: requesting shutdown");
        cx.update(|cx| cx.quit());
    })
    .detach();
}
