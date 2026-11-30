//! Opens the shell: its entity and the bar surface.

use gpui_kit::{AnyWindowHandle, App, Entity, prelude::*};
use log::{error, info, warn};

use crate::services::session::{Session, SessionConfig};
use crate::ui::bar;
use crate::ui::shell::{BAR_NAMESPACE, ShellApp, StartupRuntimes, StartupSettings};

/// Open the bar surface.
///
/// The window renders the application entity as its root. The open therefore
/// runs at the app level, outside an update of that entity.
pub(in crate::ui) fn open_bar_surface(entity: &Entity<ShellApp>, cx: &mut App) {
    let should_open = entity.update(cx, |shell, _| {
        shell.bar_open_pending = false;
        shell.bar_window.is_none() && shell.bar_target.is_some()
    });
    if !should_open {
        return;
    }

    let Some((options, display_id)) = entity.read(cx).bar_window_options(cx) else {
        warn!("the compositor reported no outputs; the bar stays closed");
        return;
    };
    let monitor_name = entity
        .read(cx)
        .bar_target
        .as_ref()
        .and_then(|target| target.monitor_name.clone());

    match cx.open_window(options, move |_window, _cx| entity.clone()) {
        Ok(handle) => {
            let handle = AnyWindowHandle::from(handle);
            entity.update(cx, |shell, _cx| {
                shell.bar_window = Some(handle);
            });
            info!(
                "bar opened on display_id={display_id:?} monitor={monitor_name:?} namespace={BAR_NAMESPACE} exclusive_zone={}",
                bar::BAR_HEIGHT
            );
        }
        Err(error) => {
            error!("failed to open the bar surface: {error:#}");
        }
    }
}

/// Open the real bar. This is the normal launch path.
pub fn open_shell(
    cx: &mut App,
    commands: async_channel::Receiver<crate::services::command_server::DispatchRequest>,
) {
    // The bar surface opens when the compositor reports its outputs. The
    // entity owns that decision, because the snapshot carries the output
    // scale that the layer surface needs.
    cx.spawn(async move |cx| {
        let startup = cx
            .background_executor()
            .spawn(async { StartupSettings::load() })
            .await;
        let session = match Session::start(SessionConfig::from_env()) {
            Ok(session) => session,
            Err(error) => {
                error!("failed to start the Hyprland session: {error}");
                std::process::exit(1);
            }
        };
        let runtimes = match StartupRuntimes::start(&startup) {
            Ok(runtimes) => runtimes,
            Err(error) => {
                error!("failed to start the shell runtimes: {error}");
                std::process::exit(1);
            }
        };
        let shell = cx.update(|cx| cx.new(|cx| ShellApp::new(cx, startup, session, runtimes)));
        while let Ok((command, reply)) = commands.recv().await {
            shell.update(cx, |shell, cx| {
                shell.dispatch_command_request(&command, reply, cx);
            });
        }
    })
    .detach();
}
