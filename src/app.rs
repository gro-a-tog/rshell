//! The rshell application root.
//!
//! `ShellApp` owns the confirmed compositor state, the Hyprland session
//! runtime, and the layer-shell bar surface. A normal launch opens one bar
//! surface on the preferred output. The ordinary window stays available as a
//! smoke path so the shell can be checked without a compositor.
//!
//! The state rules are strict:
//!
//! - The session runtime owns every socket. It runs on its own threads.
//! - `Coordinator` owns the confirmed state. Only compositor evidence changes
//!   the selected workspace or the focused window.
//! - A click sends a typed intent. The selection moves when the compositor
//!   confirms it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, DisplayChanges, DisplayEvent, DisplayId, Entity,
    FocusHandle, Focusable, IntoElement, MouseButton, PlatformDisplay, Render, Subscription,
    Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, div, img, layer_shell,
    prelude::*, px, rgba, size,
};
use uuid::Uuid;

use crate::application::Coordinator;
use crate::capture::{CaptureController, CapturedFrame, frame_to_render_image};
use crate::domain::{
    Action, ActionId, ActionResult, SessionGeneration, ShellState, WindowId, WorkspaceId,
};
use crate::services::output_router::OutputRouter;
use crate::services::overview_state::OverviewCoordinator;
use crate::services::session::{Session, SessionConfig, SessionUpdate};
use crate::services::state_sync::{
    ConnectionStatus, SessionAvailability, apply_event, apply_monitors, apply_snapshot,
};
use crate::theme::{ControlState, MaterialType, Tokens, materials};
use crate::top_bar;

/// Namespace of the bar's layer-shell surface.
const BAR_NAMESPACE: &str = "rshell-bar";

/// Environment variable that names the preferred Hyprland output.
const OUTPUT_ENV: &str = "RSHELL_OUTPUT";

/// How long the shell waits for the compositor before it opens the bar
/// without compositor information.
const BAR_OPEN_FALLBACK_MS: u64 = 750;

/// The output, display, and logical width that identify one bar surface.
#[derive(Clone, Debug, PartialEq)]
struct BarTarget {
    monitor_name: Option<String>,
    display_id: DisplayId,
    logical_width: f32,
}

/// One pending request to open a child window.
///
/// GPUI draws a new window before `open_window` returns. If the child reads
/// `ShellApp` during that first draw, opening it from a shell update would
/// create a nested read of an entity that is already mutably borrowed. The
/// shell opens child windows after the current update and uses this token to
/// cancel stale requests.
#[derive(Clone)]
struct DeferredWindowRequest {
    active: Rc<Cell<bool>>,
}

impl DeferredWindowRequest {
    fn new() -> Self {
        Self {
            active: Rc::new(Cell::new(true)),
        }
    }

    fn is_active(&self) -> bool {
        self.active.get()
    }

    fn cancel(&self) {
        self.active.set(false);
    }
}

/// Open a child window after the current shell update has ended.
///
/// GPUI draws the new root view before `open_window` returns. A child that
/// reads `ShellApp` during that first draw would otherwise read an entity
/// that is already mutably borrowed. The deferred callback runs at the app
/// level, so the shell entity is free while the child renders.
fn defer_window_open<V: Render + 'static>(
    cx: &mut Context<ShellApp>,
    request: DeferredWindowRequest,
    label: &'static str,
    options: WindowOptions,
    build_root_view: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    on_open: impl FnOnce(&mut ShellApp, AnyWindowHandle) + 'static,
    on_error: impl FnOnce(&mut ShellApp) + 'static,
) {
    let shell = cx.entity();
    cx.defer(move |cx| {
        if !request.is_active() {
            return;
        }
        match cx.open_window(options, build_root_view) {
            Ok(handle) => {
                let handle = AnyWindowHandle::from(handle);
                shell.update(cx, |shell, cx| {
                    on_open(shell, handle);
                    cx.notify();
                });
            }
            Err(error) => {
                eprintln!("rshell: failed to open {label} window: {error:#}");
                shell.update(cx, |shell, cx| {
                    on_error(shell);
                    cx.notify();
                });
            }
        }
    });
}

/// The rshell application root.
pub struct ShellApp {
    tokens: Tokens,
    coordinator: Coordinator,
    session: Session,
    status: ConnectionStatus,
    availability: SessionAvailability,
    generation: SessionGeneration,
    time: String,
    overview: OverviewCoordinator,
    capture_controller: Option<CaptureController>,
    capture_target_address: Option<String>,
    overview_panel: Option<AnyWindowHandle>,
    overview_panel_entity: Option<Entity<OverviewPanel>>,
    settings_window: Option<AnyWindowHandle>,
    settings_entity: Option<Entity<SettingsPanel>>,
    /// The pending Settings window request, if any.
    settings_window_request: Option<DeferredWindowRequest>,
    notifications_window: Option<AnyWindowHandle>,
    notifications_entity: Option<Entity<NotificationsView>>,
    /// The pending notifications window request, if any.
    notifications_window_request: Option<DeferredWindowRequest>,
    /// The diagnostics window, when it is open.
    diagnostics_window: Option<AnyWindowHandle>,
    diagnostics_entity: Option<Entity<DiagnosticsView>>,
    /// The pending diagnostics window request, if any.
    diagnostics_window_request: Option<DeferredWindowRequest>,
    /// The optional Wayland clipboard selection worker.
    clipboard_worker: Option<crate::services::clipboard_worker::ClipboardWorker>,
    /// Bounded clipboard entries kept only in memory.
    clipboard_history: crate::services::clipboard_history::ClipboardHistory,
    /// Current clipboard service status.
    clipboard_status: crate::services::clipboard_history::ClipboardStatus,
    /// Whether a worker clear is waiting for its ordered acknowledgement.
    clipboard_clear_pending: bool,
    /// The clipboard history window, when it is open.
    clipboard_window: Option<AnyWindowHandle>,
    clipboard_entity: Option<Entity<ClipboardHistoryView>>,
    /// The pending clipboard history window request, if any.
    clipboard_window_request: Option<DeferredWindowRequest>,
    wallpaper_runtime: crate::services::wallpaper_runtime::WallpaperRuntime,
    /// Whether the current wallpaper apply was initiated by the user (via
    /// Settings). Only user applies persist and update Settings status.
    wallpaper_user_apply_pending: bool,
    brightness_level: Option<u8>,
    brightness_error: Option<String>,
    keyboard_layout: Option<String>,
    keyboard_pending_action: Option<ActionId>,
    device_state: crate::services::device_state::DeviceServiceState,
    last_volume: Option<u8>,
    volume_worker: Option<crate::services::volume_worker::VolumeWorker>,
    osd: OsdState,
    backlight_worker: Option<crate::services::backlight_worker::BacklightWorker>,
    battery_worker: Option<crate::services::battery_worker::BatteryWorker>,
    media_worker: Option<crate::services::mpris_worker::MediaWorker>,
    tray_worker: Option<crate::services::tray_worker::TrayWorker>,
    /// Runtime status of the StatusNotifierWatcher registration.
    tray_status: crate::services::diagnostics::RuntimeStatus,
    tray_dock: crate::services::tray_dock_state::TrayDockState,
    /// The desktop entries that the shell can launch.
    app_catalog: crate::services::app_launcher::AppCatalog,
    /// Whether the launcher worker has published its desktop-entry catalog.
    launcher_catalog_loaded: bool,
    /// The serialized launcher worker. It owns the catalog and starts apps.
    launcher_worker: Option<crate::services::app_launcher::LauncherWorker>,
    /// The launcher window, when it is open.
    launcher_window: Option<AnyWindowHandle>,
    launcher_entity: Option<Entity<LauncherView>>,
    /// The pending launcher window request, if any.
    launcher_window_request: Option<DeferredWindowRequest>,
    /// The running applications, grouped for the dock.
    dock_apps: Vec<crate::services::dock::DockApp>,
    /// The accepted shell configuration. It owns the appearance preferences and
    /// the bar layout choices.
    shell_config: crate::services::shell_config::ShellConfig,
    /// The runtime that persists configuration updates off the UI thread.
    shell_config_runtime: crate::services::shell_config::ShellConfigRuntime,
    keyboard_name: Option<String>,
    keyboard_action_counter: u64,
    last_notification_revision: u64,
    notification_shutdown_tx: Option<std::sync::mpsc::Sender<()>>,
    notification_server_thread: Option<std::thread::JoinHandle<()>>,
    /// Runtime status of the notification service.
    notification_status:
        std::sync::Arc<std::sync::Mutex<crate::services::diagnostics::RuntimeStatus>>,
    /// The last volume service error.
    volume_error: Option<String>,
    /// Whether the battery service confirmed that no battery is available.
    battery_unavailable: bool,
    /// Bounded history of failed user actions.
    failure_history: crate::services::diagnostics::FailureHistory,
    #[allow(dead_code)]
    notification_coordinator: std::sync::Arc<
        std::sync::Mutex<crate::services::notification_state::NotificationCoordinator>,
    >,
    overview_window: Option<WindowId>,
    overview_identifier: Option<String>,
    /// Capture instance counter, incremented on every capture start or
    /// retarget. The poller captures this value at spawn time and rejects
    /// frames and statuses from replaced workers.
    capture_instance: u64,
    bar_window: Option<AnyWindowHandle>,
    bar_target: Option<BarTarget>,
    /// Background wallpaper surfaces, keyed by output name.
    background_surfaces:
        std::collections::BTreeMap<String, (AnyWindowHandle, Entity<BackgroundSurface>, DisplayId)>,
    /// The currently displayed wallpaper image.
    background_image: Option<crate::services::wallpaper_runtime::DecodedWallpaper>,
    bar_open_pending: bool,
    output_router: OutputRouter,
    monitor_refresh_in_flight: bool,
    monitor_refresh_needed: bool,
    preferred_output: Option<String>,
    /// Whether this state runs without compositor-backed runtime surfaces.
    offline_mode: bool,
    _display_subscription: Option<Subscription>,
}

impl ShellApp {
    /// Build the application state and start the background runtime.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut tokens = Tokens::from_environment();
        let shell_config = crate::services::shell_config::load();
        // The saved appearance settings win over the environment defaults.
        tokens.preferences = shell_config.appearance.to_preferences();
        let session = Session::start(SessionConfig::from_env());
        let updates = session.receiver();

        // The runtime sends typed updates. The view applies them on the GPUI
        // thread and ignores anything from an obsolete session.
        cx.spawn(async move |weak, cx| {
            while let Ok(update) = updates.recv().await {
                if weak
                    .update(cx, |shell, cx| shell.handle_update(update, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // The clock belongs to this entity. It wakes up on the next minute
        // boundary and updates the bar without any other owner.
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(top_bar::seconds_until_next_minute())
                    .await;
                if weak
                    .update(cx, |shell, cx| {
                        shell.time =
                            top_bar::current_time_with(shell.shell_config.shell.clock_format);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // The bar opens as soon as the compositor reports its outputs, because
        // the snapshot also carries the output scale. A session without a
        // compositor still opens the bar after this delay.
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(BAR_OPEN_FALLBACK_MS))
                .await;
            let _ = weak.update(cx, |shell, cx| {
                if shell.bar_window.is_none() {
                    shell.sync_bar_output(cx);
                }
            });
        })
        .detach();

        cx.on_app_quit(|shell, cx| {
            if let Some(sender) = shell.notification_shutdown_tx.take() {
                let _ = sender.send(());
            }
            let worker = shell.notification_server_thread.take();
            let executor = cx.background_executor().clone();
            async move {
                if let Some(worker) = worker {
                    executor
                        .spawn(async move {
                            if worker.join().is_err() {
                                eprintln!("rshell: notification worker panicked");
                            }
                        })
                        .await;
                }
            }
        })
        .detach();

        // Wallpaper completion loop: handles startup load and Apply results.
        // Replaces per-click detached pollers with one ShellApp-owned path.
        cx.spawn(async move |weak, cx| {
            // Startup: start notification D-Bus server on a private thread.
            let _ = weak.update(cx, |shell, _cx| {
                let coord = shell.notification_coordinator.clone();
                let status = shell.notification_status.clone();
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                let handle = std::thread::spawn(move || {
                    match crate::services::dbus_notification::NotificationServer::with_coordinator(
                        coord,
                    ) {
                        Ok(server) => {
                            *status.lock().unwrap() =
                                crate::services::diagnostics::RuntimeStatus::Ready;
                            if let Err(error) = server.run_scheduler(rx) {
                                eprintln!("rshell: notification scheduler failed: {error}");
                            }
                        }
                        Err(e) => {
                            *status.lock().unwrap() =
                                crate::services::diagnostics::RuntimeStatus::Unavailable(e.to_string());
                            eprintln!("rshell: notification server failed: {e}");
                        }
                    }
                });
                shell.notification_shutdown_tx = Some(tx);
                shell.notification_server_thread = Some(handle);
            });

            // Startup: spawn tray worker.
            let _ = weak.update(cx, |shell, _cx| {
                match crate::services::tray_worker::TrayWorker::spawn() {
                    Ok(worker) => {
                        shell.tray_worker = Some(worker);
                        shell.tray_status = crate::services::diagnostics::RuntimeStatus::Pending;
                    }
                    Err(error) => {
                        shell.tray_status =
                            crate::services::diagnostics::RuntimeStatus::Unavailable(error.clone());
                        shell.failure_history
                            .record("Register system tray", error);
                    }
                }
            });

            // Startup: spawn the launcher worker. It discovers the desktop
            // entries on its own thread and publishes the catalog.
            let _ = weak.update(cx, |shell, _cx| {
                shell.launcher_worker =
                    Some(crate::services::app_launcher::LauncherWorker::spawn());
            });

            // Startup: spawn the clipboard worker only when the user opted in.
            let _ = weak.update(cx, |shell, _cx| {
                if shell.shell_config.shell.clipboard_history {
                    shell.start_clipboard_worker();
                }
            });

            // Startup: spawn media worker.
            let _ = weak.update(cx, |shell, _cx| {
                let worker = crate::services::mpris_worker::MediaWorker::spawn();
                let _ = worker
                    .cmd_tx
                    .send(crate::services::mpris_worker::MediaCommand::Refresh);
                shell.media_worker = Some(worker);
            });

            // Startup: spawn battery worker.
            let _ = weak.update(cx, |shell, _cx| {
                let worker = crate::services::battery_worker::BatteryWorker::spawn();
                let _ = worker
                    .cmd_tx
                    .send(crate::services::battery_worker::BatteryCommand::Read);
                shell.battery_worker = Some(worker);
            });

            // Startup: spawn backlight worker.
            let _ = weak.update(cx, |shell, _cx| {
                let worker = crate::services::backlight_worker::BacklightWorker::spawn();
                let _ = worker
                    .cmd_tx
                    .send(crate::services::backlight_worker::BacklightCommand::Read);
                shell.backlight_worker = Some(worker);
            });

            // Startup: spawn serialized volume worker.
            let _ = weak.update(cx, |shell, _cx| {
                let worker = crate::services::volume_worker::VolumeWorker::spawn();
                let _ = worker
                    .cmd_tx
                    .send(crate::services::volume_worker::VolumeCommand::Read);
                shell.volume_worker = Some(worker);
            });

            // Startup: apply saved static wallpaper if configured.
            let _ = weak.update(cx, |shell, cx| {
                let settings = shell.wallpaper_runtime.settings().clone();
                if settings.mode == crate::services::wallpaper::WallpaperMode::Static
                    && let Some(path) = settings.static_path.clone()
                {
                    shell.apply_wallpaper_static(path);
                } else if settings.mode == crate::services::wallpaper::WallpaperMode::Slideshow
                    && let Some(folder) = settings.slideshow_folder.clone()
                {
                    let interval = settings.interval_seconds;
                    let _ = shell.apply_wallpaper_slideshow(folder, interval);
                }
                cx.notify();
            });

            // Poll loop: handle results from startup and Apply.
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let result = weak.update(cx, |shell, cx| {
                    // Advance slideshow if active.
                    if shell.wallpaper_runtime.slideshow_active
                        && shell.wallpaper_runtime.advance_slideshow().is_some()
                    {
                        cx.notify();
                    }
                    // Poll command server requests.
                    shell.poll_command_requests(cx);
                    // Poll the shell configuration runtime (non-blocking).
                    shell.poll_shell_config_result(cx);
                    // Poll volume worker (non-blocking).
                    if let Some(worker) = &shell.volume_worker {
                        while let Ok(result) = worker.result_rx.try_recv() {
                            let is_adjusted = matches!(
                                result,
                                crate::services::volume_worker::VolumeResult::Adjusted(_)
                            );
                            match result {
                                crate::services::volume_worker::VolumeResult::Reading(r)
                                | crate::services::volume_worker::VolumeResult::Adjusted(r) => {
                                    let pct = r.percentage();
                                    shell
                                        .device_state
                                        .set_volume("@DEFAULT_AUDIO_SINK@".to_owned(), pct);
                                    shell
                                        .device_state
                                        .set_muted("@DEFAULT_AUDIO_SINK@", r.muted);
                                    shell.last_volume = Some(pct);
                                    shell.volume_error = None;
                                    if is_adjusted {
                                        shell.osd.set(format!("Volume {}%", pct));
                                    }
                                    cx.notify();
                                }
                                crate::services::volume_worker::VolumeResult::Error(e) => {
                                    shell.device_state.remove_volume("@DEFAULT_AUDIO_SINK@");
                                    shell.volume_error = Some(e.clone());
                                    shell.failure_history
                                        .record("Read or adjust volume", e.clone());
                                    shell.osd.set(format!("Volume error: {}", e));
                                    cx.notify();
                                }
                            }
                        }
                    }
                    // Poll tray worker (non-blocking).
                    if let Some(worker) = &shell.tray_worker {
                        while let Ok(result) = worker.result_rx.try_recv() {
                            match result {
                                crate::services::tray_worker::TrayResult::Registered {
                                    owns_service,
                                } => {
                                    shell.tray_status = if owns_service {
                                        crate::services::diagnostics::RuntimeStatus::Ready
                                    } else {
                                        crate::services::diagnostics::RuntimeStatus::Unavailable(
                                            "another StatusNotifierWatcher owns the bus name"
                                                .to_owned(),
                                        )
                                    };
                                }
                                crate::services::tray_worker::TrayResult::Items(items) => {
                                    shell.tray_dock.clear_trays();
                                    for item in &items {
                                        shell.tray_dock.register_tray(
                                            crate::services::status_notifier::to_tray_entry(item),
                                        );
                                    }
                                    cx.notify();
                                }
                                crate::services::tray_worker::TrayResult::Activated(_) => {
                                    cx.notify();
                                }
                                crate::services::tray_worker::TrayResult::ActivateFailed(
                                    _,
                                    error,
                                ) => {
                                    shell.failure_history
                                        .record("Activate system tray item", error.clone());
                                    shell.osd.set(format!("Tray action failed: {error}"));
                                    cx.notify();
                                }
                            }
                        }
                    }
                    // Poll launcher worker (non-blocking).
                    let launcher_results: Vec<crate::services::app_launcher::LauncherResult> = shell
                        .launcher_worker
                        .as_ref()
                        .map(|worker| {
                            let mut results = Vec::new();
                            while let Ok(result) = worker.result_rx.try_recv() {
                                results.push(result);
                            }
                            results
                        })
                        .unwrap_or_default();
                    for result in launcher_results {
                        match result {
                            crate::services::app_launcher::LauncherResult::Catalog(catalog) => {
                                shell.app_catalog = catalog;
                                shell.launcher_catalog_loaded = true;
                                shell.refresh_dock();
                                if let Some(launcher) = &shell.launcher_entity {
                                    launcher.update(cx, |_launcher, cx| cx.notify());
                                }
                                cx.notify();
                            }
                            crate::services::app_launcher::LauncherResult::Started { id, .. } => {
                                let name = shell
                                    .app_catalog
                                    .get(&id)
                                    .map(|entry| entry.name.clone())
                                    .unwrap_or_else(|| id.clone());
                                shell.osd.set(format!("Launched {name}"));
                                shell.close_launcher(cx);
                                cx.notify();
                            }
                            crate::services::app_launcher::LauncherResult::Failed { id, message } => {
                                shell.failure_history
                                    .record("Launch application", message.clone());
                                let name = shell
                                    .app_catalog
                                    .get(&id)
                                    .map(|entry| entry.name.clone())
                                    .unwrap_or_else(|| id.clone());
                                shell.osd.set(format!("Launch failed for {name}: {message}"));
                                cx.notify();
                            }
                        }
                    }
                    // Poll the optional clipboard worker (non-blocking).
                    let clipboard_results: Vec<
                        crate::services::clipboard_worker::ClipboardWorkerResult,
                    > = shell
                        .clipboard_worker
                        .as_ref()
                        .map(|worker| {
                            let mut results = Vec::new();
                            while let Ok(result) = worker.result_rx.try_recv() {
                                results.push(result);
                            }
                            results
                        })
                        .unwrap_or_default();
                    for result in clipboard_results {
                        match result {
                            crate::services::clipboard_worker::ClipboardWorkerResult::Ready => {
                                shell.clipboard_status =
                                    crate::services::clipboard_history::ClipboardStatus::Ready;
                            }
                            crate::services::clipboard_worker::ClipboardWorkerResult::Text(text) => {
                                if !shell.clipboard_clear_pending {
                                    shell.clipboard_history.insert(text);
                                }
                                shell.clipboard_status =
                                    crate::services::clipboard_history::ClipboardStatus::Ready;
                            }
                            crate::services::clipboard_worker::ClipboardWorkerResult::Cleared => {
                                shell.clipboard_history.clear();
                                shell.clipboard_clear_pending = false;
                            }
                            crate::services::clipboard_worker::ClipboardWorkerResult::TransferFailed(
                                error,
                            ) => {
                                shell.failure_history
                                    .record("Read clipboard selection", error.clone());
                                shell.clipboard_status =
                                    crate::services::clipboard_history::ClipboardStatus::TransferFailed(error);
                            }
                            crate::services::clipboard_worker::ClipboardWorkerResult::Unavailable(
                                error,
                            ) => {
                                shell.clipboard_clear_pending = false;
                                shell.clipboard_status =
                                    crate::services::clipboard_history::ClipboardStatus::Unavailable(error);
                            }
                        }
                        if let Some(entity) = &shell.clipboard_entity {
                            entity.update(cx, |_view, cx| cx.notify());
                        }
                        cx.notify();
                    }
                    // Poll media worker (non-blocking).
                    if let Some(worker) = &shell.media_worker {
                        while let Ok(result) = worker.result_rx.try_recv() {
                            match result {
                                crate::services::mpris_worker::MediaResult::Players(infos) => {
                                    shell.device_state.clear_media_players();
                                    for info in infos {
                                        shell.device_state.set_media_player(
                                            crate::services::device_state::MediaPlayerState {
                                                player: info.player,
                                                status: match info.status {
                                                    crate::services::mpris::MediaStatus::Playing => {
                                                        crate::services::device_state::PlaybackStatus::Playing
                                                    }
                                                    crate::services::mpris::MediaStatus::Paused => {
                                                        crate::services::device_state::PlaybackStatus::Paused
                                                    }
                                                    crate::services::mpris::MediaStatus::Stopped => {
                                                        crate::services::device_state::PlaybackStatus::Stopped
                                                    }
                                                },
                                                title: info.title,
                                                artist: info.artist,
                                                album: info.album,
                                            },
                                        );
                                    }
                                    cx.notify();
                                }
                                crate::services::mpris_worker::MediaResult::ActionConfirmed(_, _) => {
                                    cx.notify();
                                }
                                crate::services::mpris_worker::MediaResult::ActionFailed(
                                    _,
                                    _,
                                    error,
                                ) => {
                                    shell.failure_history
                                        .record("Control media playback", error.clone());
                                    shell.osd.set(format!("Media error: {}", error));
                                    cx.notify();
                                }
                            }
                        }
                    }
                    // Poll battery worker (non-blocking).
                    if let Some(worker) = &shell.battery_worker {
                        while let Ok(result) = worker.result_rx.try_recv() {
                            match result {
                                crate::services::battery_worker::BatteryResult::Reading(r) => {
                                    shell.device_state.set_battery(
                                        crate::services::device_state::BatteryState {
                                            device: r.device,
                                            percentage: r.percentage,
                                            charging: r.charging,
                                            time_remaining: r.time_remaining,
                                        },
                                    );
                                    shell.battery_unavailable = false;
                                    cx.notify();
                                }
                                crate::services::battery_worker::BatteryResult::Unavailable => {
                                    shell.device_state.remove_battery();
                                    shell.battery_unavailable = true;
                                    cx.notify();
                                }
                            }
                        }
                    }
                    // Poll backlight worker (non-blocking).
                    if let Some(worker) = &shell.backlight_worker {
                        while let Ok(result) = worker.result_rx.try_recv() {
                            let is_adjusted = matches!(
                                result,
                                crate::services::backlight_worker::BacklightResult::Adjusted(_)
                            );
                            match result {
                                crate::services::backlight_worker::BacklightResult::Reading(d)
                                | crate::services::backlight_worker::BacklightResult::Adjusted(d) =>
                                {
                                    let pct = d.percentage();
                                    shell.brightness_level = Some(pct);
                                    shell.brightness_error = None;
                                    if is_adjusted {
                                        shell.osd.set(format!("Brightness {}%", pct));
                                    }
                                    cx.notify();
                                }
                                crate::services::backlight_worker::BacklightResult::Unavailable => {
                                    shell.brightness_level = None;
                                    shell.brightness_error = Some("no backlight device".to_owned());
                                    cx.notify();
                                }
                                crate::services::backlight_worker::BacklightResult::Error(e) => {
                                    shell.failure_history
                                        .record("Adjust screen brightness", e.clone());
                                    shell.brightness_error = Some(e.clone());
                                    shell.osd.set(format!("Brightness error: {}", e));
                                    cx.notify();
                                }
                            }
                        }
                    }
                    // Clear OSD when its own deadline passes.
                    if shell.osd.expired(std::time::Instant::now()) {
                        shell.osd.clear();
                        cx.notify();
                    }
                    // Detect notification changes.
                    let current_rev = shell
                        .notification_coordinator
                        .lock()
                        .unwrap()
                        .state()
                        .revision();
                    if current_rev != shell.last_notification_revision {
                        shell.last_notification_revision = current_rev;
                        if let Some(entity) = shell.notifications_entity.clone() {
                            entity.update(cx, |_v, cx| cx.notify());
                        }
                        cx.notify();
                    }
                    let polled = shell.poll_wallpaper_results();
                    if polled.is_some() {
                        cx.notify();
                    }
                    polled
                });
                match result {
                    Ok(Some(crate::services::wallpaper_runtime::ApplyResult::Success {
                        wallpaper,
                        ..
                    })) => {
                        // Publish decoded image to background surfaces.
                        let _ = weak.update(cx, |shell, cx| {
                            shell.background_image = Some(wallpaper.clone());
                            shell.reconcile_background_surfaces(cx);
                        });
                        // Only persist and report for user-initiated applies.
                        let is_user_apply = weak
                            .update(cx, |shell, _| {
                                let pending = shell.wallpaper_user_apply_pending;
                                shell.wallpaper_user_apply_pending = false;
                                pending
                            })
                            .unwrap_or(false);
                        if is_user_apply {
                            // Persist accepted settings.
                            let save_result = weak
                                .update(cx, |shell, _| shell.wallpaper_runtime.save())
                                .unwrap_or(Err("entity gone".to_owned()));
                            // Update settings panel if open.
                            let _ = weak.update(cx, |shell, cx| {
                                if let Err(error) = &save_result {
                                    shell.failure_history.record(
                                        "Persist wallpaper settings",
                                        error.clone(),
                                    );
                                }
                                if let Some(entity) = &shell.settings_entity {
                                    let msg = match save_result {
                                        Ok(()) => "Applied wallpaper".to_owned(),
                                        Err(e) => format!("Applied but persist failed: {e}"),
                                    };
                                    entity.update(cx, |panel, cx| {
                                        panel.pending = false;
                                        panel.status = Some(msg);
                                        cx.notify();
                                    });
                                }
                            });
                        }
                    }
                    Ok(Some(crate::services::wallpaper_runtime::ApplyResult::Failure(msg))) => {
                        eprintln!("rshell: wallpaper apply failed: {msg}");
                        let _ = weak.update(cx, |shell, cx| {
                            shell.wallpaper_user_apply_pending = false;
                            shell.failure_history
                                .record("Apply wallpaper", msg.clone());
                            if let Some(entity) = &shell.settings_entity {
                                let msg = format!("Error: {msg}");
                                entity.update(cx, |panel, cx| {
                                    panel.pending = false;
                                    panel.status = Some(msg);
                                    cx.notify();
                                });
                            }
                        });
                    }
                    Ok(None) => {}
                    Err(_) => break,
                }
            }
        })
        .detach();

        let preferred_output = std::env::var(OUTPUT_ENV)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .or_else(|| shell_config.shell.bar_output.clone());
        let wallpaper_settings = crate::services::wallpaper::load_settings();
        let shell_config_runtime =
            crate::services::shell_config::ShellConfigRuntime::new(shell_config.clone());

        Self::build_state(
            cx,
            tokens,
            shell_config,
            shell_config_runtime,
            session,
            wallpaper_settings,
            preferred_output,
        )
    }

    /// Build the shell state without starting runtime services.
    ///
    /// The production constructor starts each service after this state is
    /// built. Offline scenario tests use this path so they never contact a
    /// compositor, session bus, audio device, or power service.
    #[cfg(test)]
    fn new_for_test(cx: &mut Context<Self>, config_path: std::path::PathBuf) -> Self {
        let shell_config = crate::services::shell_config::ShellConfig::default();
        let shell_config_runtime = crate::services::shell_config::ShellConfigRuntime::with_path(
            shell_config.clone(),
            config_path,
        );
        Self::build_state(
            cx,
            Tokens::built_in(),
            shell_config,
            shell_config_runtime,
            Session::disabled(),
            crate::services::wallpaper::WallpaperSettings::default(),
            None,
        )
    }

    /// Build the common shell state used by production and offline tests.
    fn build_state(
        cx: &mut Context<Self>,
        tokens: Tokens,
        shell_config: crate::services::shell_config::ShellConfig,
        shell_config_runtime: crate::services::shell_config::ShellConfigRuntime,
        session: Session,
        wallpaper_settings: crate::services::wallpaper::WallpaperSettings,
        preferred_output: Option<String>,
    ) -> Self {
        let time = top_bar::current_time_with(shell_config.shell.clock_format);
        let offline_mode = session.is_inert();
        let subscription = if offline_mode {
            None
        } else {
            let entity = cx.entity();
            Some(cx.observe_displays(move |event, cx| {
                entity.update(cx, |shell, cx| shell.handle_display_event(event, cx));
            }))
        };

        Self {
            tokens,
            coordinator: Coordinator::new(),
            session,
            status: ConnectionStatus::Connecting,
            availability: SessionAvailability::default(),
            generation: SessionGeneration::INITIAL,
            time,
            overview: OverviewCoordinator::new(),
            capture_controller: None,
            capture_target_address: None,
            overview_panel: None,
            overview_panel_entity: None,
            settings_window: None,
            settings_entity: None,
            settings_window_request: None,
            notifications_window: None,
            notifications_entity: None,
            notifications_window_request: None,
            diagnostics_window: None,
            diagnostics_entity: None,
            diagnostics_window_request: None,
            clipboard_worker: None,
            clipboard_history: crate::services::clipboard_history::ClipboardHistory::default(),
            clipboard_status: if shell_config.shell.clipboard_history {
                crate::services::clipboard_history::ClipboardStatus::Starting
            } else {
                crate::services::clipboard_history::ClipboardStatus::Disabled
            },
            clipboard_clear_pending: false,
            clipboard_window: None,
            clipboard_entity: None,
            clipboard_window_request: None,
            wallpaper_runtime: crate::services::wallpaper_runtime::WallpaperRuntime::new(
                wallpaper_settings,
            ),
            wallpaper_user_apply_pending: false,
            brightness_level: None,
            brightness_error: None,
            keyboard_layout: None,
            keyboard_pending_action: None,
            device_state: crate::services::device_state::DeviceServiceState::new(),
            last_volume: None,
            volume_worker: None,
            osd: OsdState::default(),
            backlight_worker: None,
            battery_worker: None,
            media_worker: None,
            tray_worker: None,
            tray_status: crate::services::diagnostics::RuntimeStatus::Pending,
            tray_dock: crate::services::tray_dock_state::TrayDockState::new(),
            app_catalog: crate::services::app_launcher::AppCatalog::default(),
            launcher_catalog_loaded: false,
            launcher_worker: None,
            launcher_window: None,
            launcher_entity: None,
            launcher_window_request: None,
            dock_apps: Vec::new(),
            shell_config: shell_config.clone(),
            shell_config_runtime,
            keyboard_name: None,
            keyboard_action_counter: 0,
            last_notification_revision: 0,
            notification_shutdown_tx: None,
            notification_server_thread: None,
            notification_status: std::sync::Arc::new(std::sync::Mutex::new(
                crate::services::diagnostics::RuntimeStatus::Pending,
            )),
            volume_error: None,
            battery_unavailable: false,
            failure_history: crate::services::diagnostics::FailureHistory::new(),
            notification_coordinator: std::sync::Arc::new(std::sync::Mutex::new(
                crate::services::notification_state::NotificationCoordinator::new(),
            )),
            overview_window: None,
            overview_identifier: None,
            capture_instance: 0,
            bar_window: None,
            bar_target: None,
            background_surfaces: std::collections::BTreeMap::new(),
            background_image: None,
            bar_open_pending: false,
            output_router: OutputRouter::default(),
            monitor_refresh_in_flight: false,
            monitor_refresh_needed: false,
            preferred_output,
            offline_mode,
            _display_subscription: subscription,
        }
    }

    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    /// The confirmed compositor state.
    pub fn state(&self) -> &ShellState {
        self.coordinator.state()
    }

    /// The connection state shown in the status cluster.
    pub fn status(&self) -> &ConnectionStatus {
        &self.status
    }

    /// The most recent command failure shown in the status cluster.
    pub fn command_error(&self) -> Option<&str> {
        self.coordinator.last_error()
    }

    /// The workspace whose last request failed.
    pub fn failed_workspace(&self) -> Option<WorkspaceId> {
        match self.coordinator.last_failed_action() {
            Some(Action::FocusWorkspace(id)) => Some(*id),
            _ => None,
        }
    }

    /// Record the coordinator's latest failed action in the diagnostics history.
    fn record_last_coordinator_failure(&mut self) {
        let failure = self
            .coordinator
            .last_failed_action()
            .zip(self.coordinator.last_error())
            .map(|(action, message)| {
                (
                    crate::services::diagnostics::action_label(action),
                    message.to_owned(),
                )
            });
        if let Some((action, message)) = failure {
            self.failure_history.record(action, message);
        }
    }

    /// The local wall-clock time as `HH:MM`.
    pub fn time(&self) -> &str {
        &self.time
    }

    /// Whether the overview panel is currently visible.
    pub fn overview_visible(&self) -> bool {
        self.overview.state().is_visible()
    }

    #[allow(dead_code)]
    /// Ask the compositor to focus a specific window by address.
    ///
    /// The confirmed selection does not move here. It moves when the
    /// compositor reports the new active window.
    pub fn request_window(&mut self, id: WindowId) -> bool {
        let Some(runtime_session) = self.availability.command_session() else {
            self.coordinator.record_failure(
                Action::ActivateWindow(id.clone()),
                "the compositor snapshot is not live",
            );
            self.record_last_coordinator_failure();
            return false;
        };

        let request = match self
            .coordinator
            .begin_action(Action::ActivateWindow(id.clone()))
        {
            Ok(request) => request,
            Err(_) => {
                self.record_last_coordinator_failure();
                return false;
            }
        };

        match self
            .session
            .activate_window(runtime_session, request.id, id.as_str().to_owned())
        {
            Ok(()) => true,
            Err(error) => {
                self.coordinator.apply_result(ActionResult::Failed {
                    action: request.id,
                    generation: request.generation,
                    message: error.to_string(),
                });
                self.record_last_coordinator_failure();
                false
            }
        }
    }

    /// Toggle the overview panel. Showing starts the per-window capture stream;
    /// hiding stops it and returns focus.
    pub fn toggle_overview(&mut self, cx: &mut Context<Self>) {
        if self.overview.state().is_visible() {
            self.hide_overview(cx);
        } else {
            self.show_overview(cx);
        }
    }

    /// Toggle the notifications history window.
    pub fn toggle_notifications_panel(&mut self, cx: &mut Context<Self>) {
        if self.notifications_window.is_some() || self.notifications_window_request.is_some() {
            self.close_notifications(cx);
        } else {
            self.show_notifications(cx);
        }
    }

    fn show_notifications(&mut self, cx: &mut Context<Self>) {
        self.close_notifications(cx);
        let request = DeferredWindowRequest::new();
        self.notifications_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(300.), px(200.)),
                size(px(400.), px(300.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("Notifications".into()),
                ..Default::default()
            }),
            focus: true,
            ..Default::default()
        };
        let captured: Rc<RefCell<Option<Entity<NotificationsView>>>> = Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        let captured_for_result = captured.clone();
        defer_window_open(
            cx,
            request,
            "notifications",
            options,
            move |_window, cx| {
                let entity = cx.new(|_cx| NotificationsView {
                    shell: shell_entity.clone(),
                });
                *captured_for_open.borrow_mut() = Some(entity.clone());
                entity
            },
            move |shell, handle| {
                shell.notifications_window = Some(handle);
                shell.notifications_entity = captured_for_result.borrow().clone();
                shell.notifications_window_request = None;
            },
            |shell| {
                shell.notifications_window_request = None;
                shell.osd.set("Failed to open notifications");
            },
        );
    }

    fn close_notifications(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.notifications_window_request.take() {
            request.cancel();
        }
        if let Some(window) = self.notifications_window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        self.notifications_entity = None;
        cx.notify();
    }

    /// The bounded in-memory clipboard history.
    pub fn clipboard_history(&self) -> &crate::services::clipboard_history::ClipboardHistory {
        &self.clipboard_history
    }

    /// The current clipboard service status.
    pub fn clipboard_status(&self) -> &crate::services::clipboard_history::ClipboardStatus {
        &self.clipboard_status
    }

    /// Whether the user enabled clipboard history.
    pub fn clipboard_history_enabled(&self) -> bool {
        self.shell_config.shell.clipboard_history
    }

    /// Start the compositor clipboard worker after the user opts in.
    fn start_clipboard_worker(&mut self) {
        if self.clipboard_worker.is_some() {
            return;
        }
        self.clipboard_worker = Some(crate::services::clipboard_worker::ClipboardWorker::spawn());
        self.clipboard_status = crate::services::clipboard_history::ClipboardStatus::Starting;
        self.clipboard_clear_pending = false;
    }

    /// Stop the clipboard worker and erase every in-memory entry.
    fn stop_clipboard_worker(&mut self, cx: &mut Context<Self>) {
        self.clipboard_worker.take();
        self.clipboard_history.clear();
        self.clipboard_status = crate::services::clipboard_history::ClipboardStatus::Disabled;
        self.clipboard_clear_pending = false;
        self.close_clipboard_history(cx);
    }

    /// Toggle the clipboard history window.
    pub fn toggle_clipboard_history(&mut self, cx: &mut Context<Self>) {
        if self.clipboard_window.is_some() || self.clipboard_window_request.is_some() {
            self.close_clipboard_history(cx);
        } else if self.clipboard_history_enabled() {
            self.show_clipboard_history(cx);
        } else {
            self.osd.set("Clipboard history is disabled");
        }
    }

    /// Show the clipboard history window.
    fn show_clipboard_history(&mut self, cx: &mut Context<Self>) {
        self.close_clipboard_history(cx);
        let request = DeferredWindowRequest::new();
        self.clipboard_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(240.), px(160.)),
                size(px(440.), px(380.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("Clipboard History".into()),
                ..Default::default()
            }),
            focus: true,
            ..Default::default()
        };
        let captured: Rc<RefCell<Option<Entity<ClipboardHistoryView>>>> =
            Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        let captured_for_result = captured.clone();
        let tokens_snapshot = self.tokens().clone();
        defer_window_open(
            cx,
            request,
            "clipboard history",
            options,
            move |window, cx| {
                let entity = cx.new(|cx| {
                    ClipboardHistoryView::new(
                        shell_entity.clone(),
                        window,
                        cx,
                        tokens_snapshot.clone(),
                    )
                });
                *captured_for_open.borrow_mut() = Some(entity.clone());
                entity
            },
            move |shell, handle| {
                shell.clipboard_window = Some(handle);
                shell.clipboard_entity = captured_for_result.borrow().clone();
                shell.clipboard_window_request = None;
            },
            |shell| {
                shell.clipboard_window_request = None;
                shell.osd.set("Failed to open clipboard history");
            },
        );
    }

    /// Close the clipboard history window.
    fn close_clipboard_history(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.clipboard_window_request.take() {
            request.cancel();
        }
        if let Some(window) = self.clipboard_window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        self.clipboard_entity = None;
    }

    /// Clear every in-memory clipboard entry.
    pub fn clear_clipboard_history(&mut self, cx: &mut Context<Self>) {
        self.clipboard_history.clear();
        self.clipboard_clear_pending = false;
        if let Some(worker) = &self.clipboard_worker {
            match worker
                .cmd_tx
                .send(crate::services::clipboard_worker::ClipboardWorkerCommand::Clear)
            {
                Ok(()) => self.clipboard_clear_pending = true,
                Err(error) => self
                    .failure_history
                    .record("Clear clipboard history", error.to_string()),
            }
        }
        if let Some(entity) = &self.clipboard_entity {
            entity.update(cx, |_view, cx| cx.notify());
        }
        self.osd.set("Clipboard history cleared");
        cx.notify();
    }

    /// Copy one history entry back to the compositor clipboard.
    pub fn copy_clipboard_entry(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let Some(text) = self
            .clipboard_history
            .entries()
            .nth(index)
            .map(|entry| entry.text().to_owned())
        else {
            return false;
        };
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        self.osd.set("Clipboard entry copied");
        cx.notify();
        true
    }

    /// Adjust brightness by delta (positive = up, negative = down).
    pub fn adjust_brightness(&mut self, delta: i8) {
        if let Some(worker) = &self.backlight_worker {
            if let Err(error) =
                worker
                    .cmd_tx
                    .send(crate::services::backlight_worker::BacklightCommand::Adjust(
                        delta,
                    ))
            {
                self.failure_history
                    .record("Adjust screen brightness", error.to_string());
            }
        } else {
            self.failure_history.record(
                "Adjust screen brightness",
                "the brightness worker is not running",
            );
        }
    }

    pub fn brightness_level(&self) -> Option<u8> {
        self.brightness_level
    }

    pub fn brightness_error(&self) -> Option<&str> {
        self.brightness_error.as_deref()
    }

    pub fn adjust_volume(&mut self, delta: i8) {
        if let Some(worker) = &self.volume_worker {
            if let Err(error) = worker
                .cmd_tx
                .send(crate::services::volume_worker::VolumeCommand::Adjust(delta))
            {
                self.failure_history
                    .record("Adjust volume", error.to_string());
            }
        } else {
            self.failure_history
                .record("Adjust volume", "the volume worker is not running");
        }
    }

    /// Request a confirmed media action for one player.
    pub fn media_action(&mut self, player: String, action: crate::services::mpris::MediaAction) {
        if let Some(worker) = &self.media_worker {
            if let Err(error) =
                worker
                    .cmd_tx
                    .send(crate::services::mpris_worker::MediaCommand::Action(
                        player, action,
                    ))
            {
                self.failure_history
                    .record("Control media playback", error.to_string());
            }
        } else {
            self.failure_history
                .record("Control media playback", "the media worker is not running");
        }
    }

    pub fn osd_message(&self) -> Option<&str> {
        self.osd.message()
    }

    /// Publish an OSD message with its own expiration deadline.
    #[allow(dead_code)]
    pub fn set_osd(&mut self, message: impl Into<String>) {
        self.osd.set(message);
    }

    #[allow(dead_code)]
    pub fn clear_osd(&mut self) {
        self.osd.clear();
    }

    pub fn keyboard_layout(&self) -> Option<&str> {
        self.keyboard_layout.as_deref()
    }

    pub fn device_state(&self) -> &crate::services::device_state::DeviceServiceState {
        &self.device_state
    }

    pub fn tray_dock(&self) -> &crate::services::tray_dock_state::TrayDockState {
        &self.tray_dock
    }

    /// The desktop entries that the shell can launch.
    pub fn app_catalog(&self) -> &crate::services::app_launcher::AppCatalog {
        &self.app_catalog
    }

    /// The running applications, grouped for the dock.
    pub fn dock_apps(&self) -> &[crate::services::dock::DockApp] {
        &self.dock_apps
    }

    /// Rebuild the dock from the confirmed compositor state.
    ///
    /// The dock shows the running windows. A window without a class cannot be
    /// grouped, so it stays out of the dock.
    pub fn refresh_dock(&mut self) {
        let windows: Vec<crate::services::dock::CompositorWindow> = self
            .state()
            .windows()
            .map(|window| crate::services::dock::CompositorWindow {
                class: window.app_id().unwrap_or_default().to_owned(),
                address: window.id().as_str().to_owned(),
                title: window.title().to_owned(),
            })
            .collect();
        self.dock_apps = crate::services::dock::build_dock(&windows, &self.app_catalog);
    }

    /// Activate one dock application.
    ///
    /// A running application focuses its window through the compositor. An
    /// application without a running window starts its desktop entry.
    pub fn activate_dock_app(&mut self, key: &str) {
        let app = self.dock_apps.iter().find(|app| app.key == key).cloned();
        let Some(app) = app else {
            return;
        };
        if let Some(window) = app.windows.first() {
            self.request_window(WindowId::new(window.address.clone()));
            return;
        }
        if let Some(entry) = &app.desktop_entry {
            self.launch_desktop_entry(entry.clone());
        }
    }

    /// Start one desktop entry through the launcher worker.
    pub fn launch_desktop_entry(&mut self, id: String) {
        if let Some(worker) = &self.launcher_worker {
            if let Err(error) =
                worker
                    .cmd_tx
                    .send(crate::services::app_launcher::LauncherCommand::Launch {
                        id,
                        args: Vec::new(),
                    })
            {
                self.failure_history
                    .record("Launch application", error.to_string());
            }
        } else {
            self.failure_history
                .record("Launch application", "the launcher worker is not running");
        }
    }

    /// Activate one tray item. The item service owns the action, so the call
    /// runs on the tray worker.
    pub fn activate_tray_item(
        &mut self,
        identity: crate::services::tray_dock_state::TrayItemIdentity,
    ) {
        if let Some(worker) = &self.tray_worker {
            if let Err(error) =
                worker
                    .cmd_tx
                    .send(crate::services::tray_worker::TrayCommand::Activate(
                        identity,
                    ))
            {
                self.failure_history
                    .record("Activate system tray item", error.to_string());
            }
        } else {
            self.failure_history.record(
                "Activate system tray item",
                "the system tray worker is not running",
            );
        }
    }

    /// The accepted shell configuration.
    pub fn shell_config(&self) -> &crate::services::shell_config::ShellConfig {
        &self.shell_config
    }

    /// The output names reported by the current compositor snapshot.
    pub fn output_names(&self) -> Vec<String> {
        self.output_router
            .outputs()
            .map(|route| route.name().to_owned())
            .collect()
    }

    /// The output that currently carries the bar, when it is known.
    pub fn current_bar_output(&self) -> Option<String> {
        self.bar_target
            .as_ref()
            .and_then(|target| target.monitor_name.clone())
    }

    /// Build a diagnostics report from confirmed runtime state.
    pub fn diagnostics_report(&self) -> crate::services::diagnostics::DiagnosticsReport {
        use crate::services::diagnostics::{
            Availability, ConnectionReport, DiagnosticsReport, FeatureReport, OutputReport,
        };

        let connection = ConnectionReport::from_status(&self.status);
        let bar_output = self.current_bar_output();
        let outputs_stale = !matches!(
            self.status,
            crate::services::state_sync::ConnectionStatus::Connected
        );
        let outputs = self
            .output_router
            .outputs()
            .map(|route| OutputReport {
                name: route.name().to_owned(),
                focused: route.focused(),
                carries_bar: bar_output.as_deref() == Some(route.name()),
                logical_width: route.logical_width().map(|width| width.round() as u32),
                stale: outputs_stale,
            })
            .collect();

        let mut features = Vec::new();
        let clipboard = match &self.clipboard_status {
            crate::services::clipboard_history::ClipboardStatus::Disabled => FeatureReport::new(
                "Clipboard history",
                Availability::Disabled,
                "Enable it in Settings > Shell; entries stay in memory",
            ),
            crate::services::clipboard_history::ClipboardStatus::Starting => FeatureReport::new(
                "Clipboard history",
                Availability::Pending,
                "Waiting for the compositor selection protocol",
            ),
            crate::services::clipboard_history::ClipboardStatus::Ready => FeatureReport::new(
                "Clipboard history",
                Availability::Ready,
                format!(
                    "{} entries; stored only in memory",
                    self.clipboard_history.len()
                ),
            ),
            crate::services::clipboard_history::ClipboardStatus::Unavailable(reason) => {
                FeatureReport::new(
                    "Clipboard history",
                    Availability::Unavailable,
                    reason.clone(),
                )
            }
            crate::services::clipboard_history::ClipboardStatus::TransferFailed(reason) => {
                FeatureReport::new("Clipboard history", Availability::Degraded, reason.clone())
            }
        };
        features.push(clipboard);

        let (tracked, unread) = {
            let coordinator = self.notification_coordinator.lock().unwrap();
            let state = coordinator.state();
            (state.tracked_count(), state.unread_count())
        };
        let notification_status = self.notification_status.lock().unwrap().clone();
        let notification_feature = match notification_status {
            crate::services::diagnostics::RuntimeStatus::Pending => FeatureReport::new(
                "Notifications",
                Availability::Pending,
                format!("Starting; {tracked} tracked, {unread} unread"),
            ),
            crate::services::diagnostics::RuntimeStatus::Ready => FeatureReport::new(
                "Notifications",
                Availability::Ready,
                format!("{tracked} tracked, {unread} unread"),
            ),
            crate::services::diagnostics::RuntimeStatus::Unavailable(reason) => {
                FeatureReport::new("Notifications", Availability::Unavailable, reason)
            }
        };
        features.push(notification_feature);

        if self.shell_config.shell.show_tray {
            let visible_trays = self.tray_dock.trays().filter(|entry| entry.visible).count();
            let tray_feature = match &self.tray_status {
                crate::services::diagnostics::RuntimeStatus::Pending => FeatureReport::new(
                    "System tray",
                    Availability::Pending,
                    "Registering the StatusNotifierWatcher",
                ),
                crate::services::diagnostics::RuntimeStatus::Ready => FeatureReport::new(
                    "System tray",
                    Availability::Ready,
                    format!("{visible_trays} visible items"),
                ),
                crate::services::diagnostics::RuntimeStatus::Unavailable(reason) => {
                    FeatureReport::new("System tray", Availability::Unavailable, reason.clone())
                }
            };
            features.push(tray_feature);
        } else {
            features.push(FeatureReport::new(
                "System tray",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_launcher {
            if self.launcher_catalog_loaded {
                features.push(FeatureReport::new(
                    "Application launcher",
                    Availability::Ready,
                    format!("{} desktop entries", self.app_catalog.len()),
                ));
            } else {
                features.push(FeatureReport::new(
                    "Application launcher",
                    Availability::Pending,
                    "Discovering XDG desktop entries",
                ));
            }
        } else {
            features.push(FeatureReport::new(
                "Application launcher",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_dock {
            features.push(FeatureReport::new(
                "Dock",
                Availability::Ready,
                format!("{} running applications", self.dock_apps.len()),
            ));
        } else {
            features.push(FeatureReport::new(
                "Dock",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_media {
            features.push(FeatureReport::new(
                "Media playback",
                Availability::Ready,
                format!(
                    "{} active MPRIS players",
                    self.device_state.media_players().count()
                ),
            ));
        } else {
            features.push(FeatureReport::new(
                "Media playback",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_volume {
            if let Some(volume) = self.device_state.volumes().next() {
                features.push(FeatureReport::new(
                    "Volume",
                    Availability::Ready,
                    format!("{}% effective volume", volume.effective_volume()),
                ));
            } else if let Some(error) = &self.volume_error {
                features.push(FeatureReport::new(
                    "Volume",
                    Availability::Unavailable,
                    error.clone(),
                ));
            } else {
                features.push(FeatureReport::new(
                    "Volume",
                    Availability::Pending,
                    "Waiting for the default audio sink",
                ));
            }
        } else {
            features.push(FeatureReport::new(
                "Volume",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_brightness {
            if let Some(level) = self.brightness_level {
                features.push(FeatureReport::new(
                    "Screen brightness",
                    Availability::Ready,
                    format!("{level}%"),
                ));
            } else if let Some(error) = &self.brightness_error {
                features.push(FeatureReport::new(
                    "Screen brightness",
                    Availability::Unavailable,
                    error.clone(),
                ));
            } else {
                features.push(FeatureReport::new(
                    "Screen brightness",
                    Availability::Pending,
                    "Waiting for a backlight device",
                ));
            }
        } else {
            features.push(FeatureReport::new(
                "Screen brightness",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_battery {
            if let Some(battery) = self.device_state.battery() {
                let mut detail = format!("{}%", battery.percentage);
                if battery.charging {
                    detail.push_str(" charging");
                }
                features.push(FeatureReport::new("Battery", Availability::Ready, detail));
            } else if self.battery_unavailable {
                features.push(FeatureReport::new(
                    "Battery",
                    Availability::Unavailable,
                    "No battery device is available",
                ));
            } else {
                features.push(FeatureReport::new(
                    "Battery",
                    Availability::Pending,
                    "Waiting for a battery reading",
                ));
            }
        } else {
            features.push(FeatureReport::new(
                "Battery",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        let wallpaper_settings = &self.wallpaper_runtime.accepted.settings;
        let wallpaper_configured = wallpaper_settings.static_path.is_some()
            || wallpaper_settings.slideshow_folder.is_some();
        let (wallpaper_availability, wallpaper_detail) = if self.background_image.is_some() {
            (
                Availability::Ready,
                format!("Image loaded on {} outputs", self.background_surfaces.len()),
            )
        } else if self.wallpaper_slideshow_active() {
            (Availability::Ready, "Slideshow is active".to_owned())
        } else if wallpaper_configured {
            (
                Availability::Pending,
                "Waiting for the configured wallpaper image".to_owned(),
            )
        } else {
            (Availability::Ready, "No wallpaper is selected".to_owned())
        };
        features.push(FeatureReport::new(
            "Wallpaper",
            wallpaper_availability,
            wallpaper_detail,
        ));
        features.push(FeatureReport::new(
            "Overview capture",
            Availability::Unavailable,
            "Per-window capture stays disabled until compositor identity binding is available",
        ));

        let failures = self.failure_history.entries().cloned().collect();

        DiagnosticsReport {
            connection,
            outputs,
            features,
            failures,
        }
    }

    /// Request a new shell configuration.
    ///
    /// The settings are validated before the request is sent. The accepted
    /// configuration changes only after the settings are saved.
    pub fn apply_shell_config(
        &mut self,
        config: crate::services::shell_config::ShellConfig,
    ) -> Result<u64, String> {
        match self.shell_config_runtime.apply(config) {
            Ok(generation) => Ok(generation),
            Err(error) => {
                self.failure_history
                    .record("Apply shell settings", error.clone());
                Err(error)
            }
        }
    }

    /// Poll the configuration worker and apply one accepted or rejected result.
    fn poll_shell_config_result(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::services::shell_config::ConfigResult> {
        let result = self.shell_config_runtime.poll_results()?;
        match &result {
            crate::services::shell_config::ConfigResult::Accepted(config) => {
                let appearance = config.appearance;
                let clock_format = config.shell.clock_format;
                let bar_output = config.shell.bar_output.clone();
                let clipboard_enabled = config.shell.clipboard_history;
                let was_clipboard_enabled = self.shell_config.shell.clipboard_history;
                self.shell_config = config.clone();
                self.tokens.preferences = appearance.to_preferences();
                self.time = top_bar::current_time_with(clock_format);
                self.preferred_output = bar_output;
                self.sync_bar_output(cx);
                if clipboard_enabled && !was_clipboard_enabled {
                    self.start_clipboard_worker();
                } else if !clipboard_enabled && was_clipboard_enabled {
                    self.stop_clipboard_worker(cx);
                }
                if let Some(entity) = &self.settings_entity {
                    entity.update(cx, |panel, cx| {
                        panel.pending = false;
                        panel.status = Some("Applied".to_owned());
                        cx.notify();
                    });
                }
                cx.notify();
            }
            crate::services::shell_config::ConfigResult::Rejected(message) => {
                self.failure_history
                    .record("Apply shell settings", message.clone());
                self.osd.set(format!("Settings error: {message}"));
                if let Some(entity) = &self.settings_entity {
                    entity.update(cx, |panel, cx| {
                        panel.pending = false;
                        panel.status = Some(format!("Error: {message}"));
                        cx.notify();
                    });
                }
                cx.notify();
            }
        }
        Some(result)
    }

    /// Toggle the application launcher window.
    pub fn toggle_launcher(&mut self, cx: &mut Context<Self>) {
        if self.launcher_window.is_some() || self.launcher_window_request.is_some() {
            self.close_launcher(cx);
        } else {
            self.show_launcher(cx);
        }
    }

    /// Show the application launcher window.
    fn show_launcher(&mut self, cx: &mut Context<Self>) {
        self.close_launcher(cx);
        let request = DeferredWindowRequest::new();
        self.launcher_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(240.), px(160.)),
                size(px(420.), px(360.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("Apps".into()),
                ..Default::default()
            }),
            focus: true,
            ..Default::default()
        };
        let captured: Rc<RefCell<Option<Entity<LauncherView>>>> = Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        let captured_for_result = captured.clone();
        let tokens_snapshot = self.tokens().clone();
        defer_window_open(
            cx,
            request,
            "launcher",
            options,
            move |window, cx| {
                let entity = cx.new(|cx| {
                    LauncherView::new(shell_entity.clone(), window, cx, tokens_snapshot.clone())
                });
                *captured_for_open.borrow_mut() = Some(entity.clone());
                entity
            },
            move |shell, handle| {
                shell.launcher_window = Some(handle);
                shell.launcher_entity = captured_for_result.borrow().clone();
                shell.launcher_window_request = None;
            },
            |shell| {
                shell.launcher_window_request = None;
                shell.osd.set("Failed to open the launcher");
            },
        );
    }

    /// Close the application launcher window.
    fn close_launcher(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.launcher_window_request.take() {
            request.cancel();
        }
        if let Some(window) = self.launcher_window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        self.launcher_entity = None;
    }

    /// Toggle the diagnostics window.
    pub fn toggle_diagnostics(&mut self, cx: &mut Context<Self>) {
        if self.diagnostics_window.is_some() || self.diagnostics_window_request.is_some() {
            self.close_diagnostics(cx);
        } else {
            self.show_diagnostics(cx);
        }
    }

    /// Show the diagnostics window.
    fn show_diagnostics(&mut self, cx: &mut Context<Self>) {
        self.close_diagnostics(cx);
        let request = DeferredWindowRequest::new();
        self.diagnostics_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(240.), px(160.)),
                size(px(640.), px(520.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("rshell Diagnostics".into()),
                ..Default::default()
            }),
            focus: true,
            ..Default::default()
        };
        let captured: Rc<RefCell<Option<Entity<DiagnosticsView>>>> = Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        let captured_for_result = captured.clone();
        let tokens_snapshot = self.tokens().clone();
        defer_window_open(
            cx,
            request,
            "diagnostics",
            options,
            move |window, cx| {
                let entity = cx.new(|cx| {
                    DiagnosticsView::new(shell_entity.clone(), window, cx, tokens_snapshot.clone())
                });
                *captured_for_open.borrow_mut() = Some(entity.clone());
                entity
            },
            move |shell, handle| {
                shell.diagnostics_window = Some(handle);
                shell.diagnostics_entity = captured_for_result.borrow().clone();
                shell.diagnostics_window_request = None;
            },
            |shell| {
                shell.diagnostics_window_request = None;
                shell.osd.set("Failed to open diagnostics");
            },
        );
    }

    /// Close the diagnostics window.
    fn close_diagnostics(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.diagnostics_window_request.take() {
            request.cancel();
        }
        if let Some(window) = self.diagnostics_window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
        self.diagnostics_entity = None;
        cx.notify();
    }

    /// Toggle the settings window. Returns the result.
    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) -> String {
        if self.settings_window.is_some() || self.settings_window_request.is_some() {
            self.close_settings(cx)
        } else {
            self.show_settings(cx);
            "opened".to_owned()
        }
    }

    /// Show the settings window.
    fn show_settings(&mut self, cx: &mut Context<Self>) {
        self.close_settings(cx);
        let request = DeferredWindowRequest::new();
        self.settings_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(200.), px(200.)),
                size(px(480.), px(360.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("rshell Settings".into()),
                ..Default::default()
            }),
            focus: true,
            ..Default::default()
        };
        let captured: Rc<RefCell<Option<Entity<SettingsPanel>>>> = Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        let captured_for_result = captured.clone();
        // Snapshot settings before opening to avoid reading ShellApp during update.
        let settings_snapshot = self.wallpaper_runtime.settings().clone();
        let config_snapshot = self.shell_config.clone();
        let tokens_snapshot = self.tokens().clone();
        defer_window_open(
            cx,
            request,
            "settings",
            options,
            move |window, cx| {
                let entity = cx.new(|cx| {
                    SettingsPanel::new(
                        shell_entity.clone(),
                        window,
                        cx,
                        settings_snapshot.clone(),
                        config_snapshot,
                        tokens_snapshot.clone(),
                    )
                });
                *captured_for_open.borrow_mut() = Some(entity.clone());
                entity
            },
            move |shell, handle| {
                shell.settings_window = Some(handle);
                shell.settings_entity = captured_for_result.borrow().clone();
                shell.settings_window_request = None;
            },
            |shell| {
                shell.settings_window_request = None;
                shell.osd.set("Failed to open settings");
            },
        );
    }

    /// Hide the settings window.
    #[allow(dead_code)]
    fn hide_settings(&mut self, cx: &mut Context<Self>) {
        self.close_settings(cx);
        cx.notify();
    }

    /// Apply a static wallpaper image path (internal, no user flag).
    pub fn apply_wallpaper_static(&mut self, path: String) -> u64 {
        self.wallpaper_runtime.apply_static(path)
    }

    /// Apply a static wallpaper image path with an explicit fit.
    pub fn apply_wallpaper_static_user_with(
        &mut self,
        path: String,
        fit: crate::services::wallpaper::WallpaperFit,
    ) -> u64 {
        self.wallpaper_user_apply_pending = true;
        self.wallpaper_runtime.apply_static_with(path, fit)
    }

    /// Apply slideshow settings (internal, no user flag).
    pub fn apply_wallpaper_slideshow(
        &mut self,
        folder: String,
        interval: u64,
    ) -> Result<u64, String> {
        self.wallpaper_runtime.apply_slideshow(folder, interval)
    }

    /// Apply slideshow settings with an explicit fit and shuffle.
    pub fn apply_wallpaper_slideshow_user_with(
        &mut self,
        folder: String,
        interval: u64,
        fit: crate::services::wallpaper::WallpaperFit,
        shuffle: bool,
    ) -> Result<u64, String> {
        match self
            .wallpaper_runtime
            .apply_slideshow_with(folder, interval, fit, shuffle)
        {
            Ok(generation) => {
                self.wallpaper_user_apply_pending = true;
                Ok(generation)
            }
            Err(error) => {
                self.failure_history
                    .record("Apply wallpaper slideshow", error.clone());
                Err(error)
            }
        }
    }

    /// Whether the active slideshow is paused.
    pub fn wallpaper_slideshow_paused(&self) -> bool {
        self.wallpaper_runtime.slideshow_paused
    }

    /// Toggle the active slideshow between paused and running.
    pub fn toggle_wallpaper_slideshow_pause(&mut self) -> bool {
        self.wallpaper_runtime.toggle_slideshow_pause()
    }

    /// Poll wallpaper worker results and persist on success.
    /// Returns the result if one was available.
    pub fn poll_wallpaper_results(
        &mut self,
    ) -> Option<crate::services::wallpaper_runtime::ApplyResult> {
        if let Some(result) = self.wallpaper_runtime.poll_results() {
            if let crate::services::wallpaper_runtime::ApplyResult::Failure(msg) = &result {
                eprintln!("rshell: wallpaper apply failed: {msg}");
            }
            Some(result)
        } else {
            None
        }
    }

    /// Get the notification unread count.
    #[allow(dead_code)]
    pub fn notification_unread_count(&self) -> u32 {
        self.notification_coordinator
            .lock()
            .unwrap()
            .state()
            .unread_count()
    }

    /// Poll for pending command-server requests and dispatch them.
    pub fn poll_command_requests(&mut self, cx: &mut Context<Self>) {
        if let Ok(rx_guard) = crate::COMMAND_RX.lock()
            && let Some(rx) = rx_guard.as_ref()
        {
            while let Ok((cmd, reply_tx)) = rx.try_recv() {
                self.dispatch_command_request(&cmd, reply_tx, cx);
            }
        }
    }

    /// Dispatch one local command request and send its bounded reply.
    fn dispatch_command_request(
        &mut self,
        command: &str,
        reply_tx: std::sync::mpsc::Sender<String>,
        cx: &mut Context<Self>,
    ) {
        let result = match command {
            "settings" => self.toggle_settings(cx),
            _ => "error: unknown command".to_owned(),
        };
        let _ = reply_tx.send(result);
    }

    /// Whether the wallpaper slideshow is active.
    #[allow(dead_code)]
    pub fn wallpaper_slideshow_active(&self) -> bool {
        self.wallpaper_runtime.slideshow_active
    }

    /// Close the settings window.
    fn close_settings(&mut self, cx: &mut Context<Self>) -> String {
        if let Some(request) = self.settings_window_request.take() {
            request.cancel();
        }
        if let Some(window) = self.settings_window.take() {
            match window.update(cx, |_, window, _| window.remove_window()) {
                Ok(()) => {
                    self.settings_entity = None;
                    "closed".to_owned()
                }
                Err(error) => {
                    eprintln!("rshell: failed to close settings window: {error:#}");
                    self.settings_window = Some(window);
                    "error: failed to close".to_owned()
                }
            }
        } else {
            self.settings_entity = None;
            "closed".to_owned()
        }
    }

    /// Show the overview panel for the focused compositor window.
    ///
    /// Capture is fail-closed: without a compositor-supplied cross-protocol
    /// identity that unambiguously binds the focused window to a capture
    /// toplevel, no capture request is made and no pixels are displayed.
    /// The card shows an explicit unavailable state with a reason.
    /// Discovery and capture are intentionally not bridged by metadata
    /// matching: an (app_id, title) count of one in the IPC snapshot does
    /// not prove that a Wayland toplevel event describes the same window.
    fn show_overview(&mut self, cx: &mut Context<Self>) {
        // Teardown any previous panel and capture before opening a new one.
        self.close_overview_panel(cx);
        self.stop_capture();

        let Some(window_id) = self.state().focused_window().cloned() else {
            // No window to show; mark the overview unavailable.
            self.overview.show_confirmed();
            if let Some(panel) = self.overview_panel_entity.as_ref() {
                panel.update(cx, |panel, cx| {
                    panel.set_unavailable("no focused window to capture".to_owned(), cx);
                });
            }
            cx.notify();
            return;
        };

        if self.state().window(&window_id).is_none() {
            self.overview.show_confirmed();
            if let Some(panel) = self.overview_panel_entity.as_ref() {
                panel.update(cx, |panel, cx| {
                    panel.set_unavailable(
                        "the focused window is no longer in the snapshot".to_owned(),
                        cx,
                    );
                });
            }
            cx.notify();
            return;
        }

        self.overview_window = Some(window_id.clone());
        self.overview_identifier = None; // no authoritative binding available

        // Open the overview panel surface on the focused output. Only mark
        // the overview visible after the panel opens successfully, so a
        // failed open never leaves a false visible state.
        let panel_opened = self.open_overview_panel(cx, &window_id);
        if panel_opened {
            self.overview.show_confirmed();
            // Fail closed: no capture is started because we cannot bind the
            // focused window to a capture toplevel by compositor identity.
            if let Some(panel) = self.overview_panel_entity.as_ref() {
                panel.update(cx, |panel, cx| {
                    panel.set_unavailable(
                        "capture unavailable: no compositor-supplied window identity for binding"
                            .to_owned(),
                        cx,
                    );
                });
            }
        } else {
            self.stop_capture();
            self.overview_window = None;
            if let Some(panel) = self.overview_panel_entity.as_ref() {
                panel.update(cx, |panel, cx| {
                    panel.set_unavailable("failed to open the overview panel".to_owned(), cx);
                });
            }
        }

        cx.notify();
    }

    /// Close the overview panel window and drop its entity handle.
    fn close_overview_panel(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.overview_panel.take()
            && let Err(error) = window.update(cx, |_, window, _| window.remove_window())
        {
            eprintln!("rshell: failed to close the overview panel: {error:#}");
        }
        self.overview_panel_entity = None;
    }

    /// Open the overview panel surface on the focused output.
    ///
    /// Returns true when the panel surface was successfully opened.
    fn open_overview_panel(&mut self, cx: &mut Context<Self>, window_id: &WindowId) -> bool {
        let shell_entity = cx.entity();
        let panel_entity = cx.new(|cx| {
            OverviewPanel::new(
                shell_entity.clone(),
                window_id.clone(),
                self.overview_identifier.clone(),
                cx,
            )
        });

        let display_id = self.focused_display_id(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(100.), px(100.)),
                size(px(640.), px(360.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some(format!("rshell overview — {}", window_id.as_str()).into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            display_id,
            app_id: Some("rshell-overview".to_owned()),
            ..Default::default()
        };

        let panel_entity_for_open = panel_entity.clone();
        match cx.open_window(options, move |_, _| panel_entity_for_open) {
            Ok(handle) => {
                self.overview_panel = Some(handle.into());
                self.overview_panel_entity = Some(panel_entity);
                true
            }
            Err(error) => {
                eprintln!("rshell: failed to open the overview panel: {error:#}");
                false
            }
        }
    }

    /// Stop the capture worker and release its resources without blocking the
    /// UI thread. A running worker can block inside Wayland registry setup, so
    /// we only signal stop and drop the join handle; the detached worker checks
    /// the stop flag after startup and releases its capture.
    fn stop_capture(&mut self) {
        self.capture_controller = None;
        self.capture_target_address = None;
        self.capture_instance = self.capture_instance.saturating_add(1);
    }

    /// Hide the overview, stop the capture stream, close the panel, and return
    /// focus.
    fn hide_overview(&mut self, cx: &mut Context<Self>) {
        self.stop_capture();
        self.close_overview_panel(cx);
        self.overview_window = None;
        self.overview_identifier = None;
        self.overview.hide_confirmed();
        cx.notify();
    }

    /// Close the overview panel window and drop its entity handle.
    fn focused_display_id(&self, cx: &App) -> Option<DisplayId> {
        let focused = self.output_router.outputs().find(|route| route.focused());
        let name = focused.map(|route| route.name().to_owned());
        let displays = cx.displays();
        if let Some(name) = name
            && let Some(display) = display_for_output(&displays, &name)
        {
            return Some(display.id());
        }
        displays
            .iter()
            .min_by_key(|display| u64::from(display.id()))
            .map(|d| d.id())
    }

    /// Accept a captured frame and forward it to the overview panel.
    ///
    /// Frames are fail-closed: they are only accepted when capture is bound
    /// by a compositor-supplied cross-protocol identity. Since no such
    /// identity can be demonstrated for the supported compositor version,
    /// frames are always discarded and no pixels are ever displayed.
    /// Ask the compositor to focus a workspace.
    ///
    /// The confirmed selection does not move here. It moves when the
    /// compositor reports the new active workspace.
    pub fn request_workspace(&mut self, id: WorkspaceId) -> bool {
        let Some(runtime_session) = self.availability.command_session() else {
            self.coordinator.record_failure(
                Action::FocusWorkspace(id),
                "the compositor snapshot is not live",
            );
            self.record_last_coordinator_failure();
            return false;
        };

        let request = match self.coordinator.begin_action(Action::FocusWorkspace(id)) {
            Ok(request) => request,
            Err(_) => {
                self.record_last_coordinator_failure();
                return false;
            }
        };

        match self
            .session
            .focus_workspace(runtime_session, request.id, id)
        {
            Ok(()) => true,
            Err(error) => {
                self.coordinator.apply_result(ActionResult::Failed {
                    action: request.id,
                    generation: request.generation,
                    message: error.to_string(),
                });
                self.record_last_coordinator_failure();
                false
            }
        }
    }

    /// Request a keyboard layout switch through the typed session worker.
    pub fn request_keyboard_layout(&mut self, _layout: &str) -> bool {
        let Some(runtime_session) = self.availability.command_session() else {
            return false;
        };
        let Some(keyboard) = self.keyboard_name.clone() else {
            return false;
        };
        self.keyboard_action_counter = self.keyboard_action_counter.wrapping_add(1);
        let action = ActionId::new(self.keyboard_action_counter);
        self.keyboard_pending_action = Some(action);
        match self
            .session
            .switch_keyboard_layout(runtime_session, action, keyboard)
        {
            Ok(()) => true,
            Err(_) => {
                self.keyboard_pending_action = None;
                false
            }
        }
    }

    pub fn next_keyboard_layout(&mut self) -> bool {
        self.request_keyboard_layout("next")
    }

    /// Apply one update from the session runtime.
    fn handle_update(&mut self, update: SessionUpdate, cx: &mut Context<Self>) {
        match update {
            SessionUpdate::Connected { session } => {
                if !self.availability.connected(session) {
                    return;
                }
                // A new connection means a new session. Every reference from
                // the old session is dropped before the fresh snapshot lands.
                self.generation = self.coordinator.reconnect();
                self.status = ConnectionStatus::Connecting;
                self.monitor_refresh_in_flight = false;
                self.monitor_refresh_needed = false;
                cx.notify();
            }
            SessionUpdate::Snapshot { session, snapshot } => {
                if !self.availability.snapshot_received(session) {
                    return;
                }
                apply_snapshot(self.coordinator.state_mut(), &snapshot);
                if let Some(layout) = &snapshot.keyboard_layout {
                    self.keyboard_layout = Some(layout.layout.clone());
                    self.keyboard_name = Some(layout.name.clone());
                }
                self.output_router.replace_monitors(&snapshot.monitors);
                self.status = ConnectionStatus::Connected;
                self.refresh_dock();
                self.sync_bar_output(cx);
                self.reconcile_background_surfaces(cx);
                cx.notify();
            }
            SessionUpdate::Event { session, event } => {
                if !self.availability.is_runtime_session(session) {
                    return;
                }

                let monitor_change = match &event {
                    crate::services::hyprland::Event::FocusedMonitor { monitor, .. } => {
                        self.output_router.set_focused(monitor);
                        Some(false)
                    }
                    crate::services::hyprland::Event::MonitorAdded { name } => {
                        self.output_router.add_monitor(name);
                        Some(true)
                    }
                    crate::services::hyprland::Event::MonitorRemoved { name } => {
                        self.output_router.remove_monitor(name);
                        Some(true)
                    }
                    crate::services::hyprland::Event::ConfigReloaded => Some(true),
                    crate::services::hyprland::Event::ActiveLayout { keyboard, layout } => {
                        if self.keyboard_name.is_none()
                            || self.keyboard_name.as_deref() == Some(keyboard.as_str())
                        {
                            if self.keyboard_name.is_none() {
                                self.keyboard_name = Some(keyboard.clone());
                            }
                            self.keyboard_layout = Some(layout.clone());
                        }
                        None
                    }
                    _ => None,
                };

                apply_event(self.coordinator.state_mut(), &event);
                self.refresh_dock();
                if let Some(needs_refresh) = monitor_change {
                    if needs_refresh {
                        self.request_monitor_refresh();
                    }
                    self.sync_bar_output(cx);
                    self.reconcile_background_surfaces(cx);
                }
                cx.notify();
            }
            SessionUpdate::Disconnected {
                session,
                reason,
                retrying,
            } => {
                if !self.availability.disconnected(session) {
                    return;
                }
                // Keep the last visible snapshot, but mark it stale and stop
                // accepting commands until a new snapshot arrives.
                self.status = ConnectionStatus::Unavailable { reason, retrying };
                let failed_requests = self
                    .coordinator
                    .fail_pending("the compositor connection ended");
                for request in failed_requests {
                    self.failure_history.record(
                        crate::services::diagnostics::action_label(&request.action),
                        "the compositor connection ended",
                    );
                }
                self.monitor_refresh_in_flight = false;
                self.monitor_refresh_needed = false;
                // Teardown the overview panel and capture on disconnect.
                self.stop_capture();
                self.close_overview_panel(cx);
                self.overview_window = None;
                self.overview_identifier = None;
                self.keyboard_layout = None;
                self.keyboard_name = None;
                self.keyboard_pending_action = None;
                // The running windows are no longer confirmed, so the dock
                // shows nothing until a new snapshot lands.
                self.dock_apps.clear();
                // Layer-shell surfaces from the old compositor must not survive
                // into the replacement session.
                self.close_background_surfaces(cx);
                cx.notify();
            }
            SessionUpdate::CommandFinished {
                session,
                action,
                result,
            } => {
                if self.availability.command_session() != Some(session) {
                    return;
                }
                let generation = self.generation;
                let failed = result.is_err();
                let outcome = match result {
                    Ok(()) => ActionResult::Completed { action, generation },
                    Err(message) => ActionResult::Failed {
                        action,
                        generation,
                        message,
                    },
                };
                let applied = self.coordinator.apply_result(outcome);
                if failed && applied {
                    self.record_last_coordinator_failure();
                }
                if self.keyboard_pending_action == Some(action) {
                    self.keyboard_pending_action = None;
                }
                cx.notify();
            }
            SessionUpdate::MonitorSnapshot { session, monitors } => {
                if !self.availability.is_runtime_session(session) {
                    return;
                }
                self.monitor_refresh_in_flight = false;
                if self.availability.is_live(session) {
                    match monitors {
                        Ok(monitors) => {
                            apply_monitors(self.coordinator.state_mut(), &monitors);
                            self.output_router.replace_monitors(&monitors);
                            self.sync_bar_output(cx);
                            self.reconcile_background_surfaces(cx);
                        }
                        Err(error) => {
                            self.failure_history
                                .record("Refresh compositor outputs", error.clone());
                            eprintln!("rshell: failed to refresh compositor monitors: {error}");
                        }
                    }
                }
                if self.monitor_refresh_needed {
                    self.request_monitor_refresh();
                }
                cx.notify();
            }
        }
    }

    /// Ask the runtime for current compositor monitor geometry.
    ///
    /// One refresh runs at a time. A later event marks another refresh as
    /// needed, so neither event order loses the newest geometry.
    fn request_monitor_refresh(&mut self) {
        self.monitor_refresh_needed = true;
        if self.monitor_refresh_in_flight {
            return;
        }
        let Some(runtime_session) = self.availability.command_session() else {
            self.monitor_refresh_needed = false;
            return;
        };

        self.monitor_refresh_needed = false;
        self.monitor_refresh_in_flight = true;
        if let Err(error) = self.session.refresh_monitors(runtime_session) {
            self.monitor_refresh_in_flight = false;
            self.failure_history
                .record("Refresh compositor outputs", error.to_string());
            eprintln!("rshell: failed to queue a compositor monitor refresh: {error}");
        }
    }

    /// The window options for the current bar target.
    fn bar_window_options(&self, cx: &App) -> Option<(WindowOptions, DisplayId)> {
        let target = self.bar_target.as_ref()?;
        let displays = cx.displays();
        let display = displays
            .iter()
            .find(|display| display.id() == target.display_id)?
            .clone();
        let bounds = display.bounds();
        // A layer surface is measured in logical pixels. The compositor scales
        // it to the output, so the surface must ask for the logical width.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                bounds.origin,
                size(px(target.logical_width), px(top_bar::BAR_HEIGHT)),
            ))),
            focus: false,
            show: true,
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: BAR_NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Top,
                anchor: layer_shell::Anchor::TOP
                    | layer_shell::Anchor::LEFT
                    | layer_shell::Anchor::RIGHT,
                exclusive_zone: Some(px(top_bar::BAR_HEIGHT)),
                exclusive_edge: Some(layer_shell::Anchor::TOP),
                margin: Some((px(0.), px(0.), px(0.), px(0.))),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
            }),
            display_id: Some(target.display_id),
            // The compositor blurs what is behind the surface. The bar draws
            // its Meniscus tint on top of that blur. Power saving and the
            // solid fallbacks ask for no blur.
            window_background: materials::glass_window_background(&self.tokens),
            app_id: Some("rshell".to_owned()),
            ..Default::default()
        };
        Some((options, target.display_id))
    }

    /// Close the bar surface.
    fn close_bar_surface(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.bar_window.take()
            && let Err(error) = window.update(cx, |_, window, _| window.remove_window())
        {
            eprintln!("rshell: failed to close the bar surface: {error:#}");
        }
    }

    /// Reconcile background wallpaper surfaces with the current output routes.
    /// Creates a Background layer-shell window per routed output and closes
    /// surfaces for removed outputs.
    fn reconcile_background_surfaces(&mut self, cx: &mut Context<Self>) {
        let displays = cx.displays();
        let available_outputs: std::collections::BTreeMap<String, DisplayId> = self
            .output_router
            .outputs()
            .filter_map(|route| {
                display_for_output(&displays, route.name())
                    .map(|display| (route.name().to_owned(), display.id()))
            })
            .collect();

        // Convert the shared image once.
        let shared_render_image = self.background_image.as_ref().and_then(|img| {
            crate::services::wallpaper_runtime::wallpaper_to_render_image(img).ok()
        });
        let image_size = self
            .background_image
            .as_ref()
            .map(|image| (image.width, image.height));
        let fit = self.wallpaper_runtime.settings().fit;

        // Close surfaces for outputs no longer present.
        let removed: Vec<String> = self
            .background_surfaces
            .iter()
            .filter(|(name, (_, _, display_id))| {
                available_outputs.get(*name).copied() != Some(*display_id)
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in removed {
            if let Some((handle, _entity, _display_id)) = self.background_surfaces.remove(&name) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }

        // Update existing surfaces with the shared image and fit.
        for (_handle, entity, _display_id) in self.background_surfaces.values() {
            let img = shared_render_image.clone();
            entity.update(cx, |surface, cx| {
                surface.set_render_image(img, image_size);
                surface.set_fit(fit);
                cx.notify();
            });
        }

        // Open a background surface for each new output.
        for (output_name, display_id) in &available_outputs {
            if self.background_surfaces.contains_key(output_name) {
                continue;
            }
            let display = displays.iter().find(|display| display.id() == *display_id);
            let Some(display) = display.cloned() else {
                continue;
            };

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    display.bounds().origin,
                    display.bounds().size,
                ))),
                focus: false,
                show: true,
                kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                    namespace: "rshell.wallpaper".to_owned(),
                    layer: layer_shell::Layer::Background,
                    anchor: layer_shell::Anchor::TOP
                        | layer_shell::Anchor::BOTTOM
                        | layer_shell::Anchor::LEFT
                        | layer_shell::Anchor::RIGHT,
                    exclusive_zone: None,
                    exclusive_edge: None,
                    margin: Some((px(0.), px(0.), px(0.), px(0.))),
                    keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                }),
                display_id: Some(display.id()),
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some("rshell".to_owned()),
                ..Default::default()
            };

            let entity = cx.new(|_| {
                BackgroundSurface::new_from_render_image(
                    shared_render_image.clone(),
                    image_size,
                    fit,
                )
            });
            match cx.open_window(options, |_, _cx| entity.clone()) {
                Ok(handle) => {
                    self.background_surfaces
                        .insert(output_name.clone(), (handle.into(), entity, *display_id));
                }
                Err(error) => {
                    eprintln!("rshell: failed to open background surface: {error:#}");
                }
            }
        }
    }

    fn close_background_surfaces(&mut self, cx: &mut Context<Self>) {
        let surfaces: std::collections::BTreeMap<
            String,
            (AnyWindowHandle, Entity<BackgroundSurface>, DisplayId),
        > = std::mem::take(&mut self.background_surfaces);
        for (handle, _, _) in surfaces.into_values() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Select the output that should carry the bar.
    fn select_bar_target(&self, displays: &[Rc<dyn PlatformDisplay>]) -> Option<BarTarget> {
        let available: BTreeSet<_> = self
            .output_router
            .outputs()
            .filter(|route| display_for_output(displays, route.name()).is_some())
            .map(|route| route.name().to_owned())
            .collect();

        if let Some(route) = self
            .output_router
            .select(self.preferred_output.as_deref(), &available)
            && let Some(display) = display_for_output(displays, route.name())
        {
            let width = route
                .logical_width()
                .unwrap_or_else(|| f32::from(display.bounds().size.width));
            return Some(BarTarget {
                monitor_name: Some(route.name().to_owned()),
                display_id: display.id(),
                logical_width: width,
            });
        }

        // Before the first compositor snapshot, use a deterministic display.
        // A later snapshot replaces this fallback with a named output.
        let display = displays
            .iter()
            .min_by_key(|display| u64::from(display.id()))?
            .clone();
        Some(BarTarget {
            monitor_name: None,
            display_id: display.id(),
            logical_width: f32::from(display.bounds().size.width),
        })
    }

    /// Move the bar to the selected output when that output changes.
    fn sync_bar_output(&mut self, cx: &mut Context<Self>) {
        if self.offline_mode {
            return;
        }
        let displays = cx.displays();
        if displays.is_empty() {
            self.close_bar_surface(cx);
            self.bar_target = None;
            return;
        }

        let Some(target) = self.select_bar_target(&displays) else {
            self.close_bar_surface(cx);
            self.bar_target = None;
            return;
        };

        let same_display = self
            .bar_target
            .as_ref()
            .is_some_and(|current| current.display_id == target.display_id);
        if same_display {
            let old_width = self
                .bar_target
                .as_ref()
                .map(|current| current.logical_width);
            self.bar_target = Some(target.clone());

            if old_width != Some(target.logical_width)
                && let Some(window) = self.bar_window.as_ref()
            {
                // The fallback surface opens before the first snapshot, so its
                // width can differ from the compositor's logical width at
                // fractional scale. Resize the existing surface in place.
                let resized = window
                    .update(cx, |_, window, _| {
                        window.resize(size(px(target.logical_width), px(top_bar::BAR_HEIGHT)));
                    })
                    .is_ok();
                if resized {
                    return;
                }
                self.close_bar_surface(cx);
            }

            if self.bar_window.is_some() || self.bar_open_pending {
                return;
            }
            self.schedule_bar_open(cx);
            return;
        }

        // A different display needs a new layer surface. Close the old one
        // first so two bars can never reserve space on two outputs.
        self.close_bar_surface(cx);
        self.bar_target = Some(target);
        self.schedule_bar_open(cx);
    }

    /// Schedule one deferred bar open.
    fn schedule_bar_open(&mut self, cx: &mut Context<Self>) {
        if self.bar_open_pending {
            return;
        }
        self.bar_open_pending = true;
        let entity = cx.entity();
        cx.defer(move |cx| open_bar_surface(&entity, cx));
    }

    /// React to an output change.
    fn handle_display_event(&mut self, event: DisplayEvent, cx: &mut Context<Self>) {
        match event {
            DisplayEvent::Removed(display_id) => {
                if self
                    .bar_target
                    .as_ref()
                    .is_some_and(|target| target.display_id == display_id)
                {
                    self.close_bar_surface(cx);
                    self.bar_target = None;
                }
                let removed: Vec<String> = self
                    .background_surfaces
                    .iter()
                    .filter(|(_, (_, _, surface_display_id))| *surface_display_id == display_id)
                    .map(|(name, _)| name.clone())
                    .collect();
                for name in removed {
                    if let Some((handle, _, _)) = self.background_surfaces.remove(&name) {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                }
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
                self.reconcile_background_surfaces(cx);
            }
            DisplayEvent::Added(_) => {
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
                self.reconcile_background_surfaces(cx);
            }
            DisplayEvent::Changed { changes, .. } if changes.contains(DisplayChanges::BOUNDS) => {
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
                self.reconcile_background_surfaces(cx);
            }
            _ => {}
        }
    }
}

impl Render for ShellApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        top_bar::render(self, cx)
    }
}

/// The overview panel surface.
///
/// Renders one session-scoped window card with live captured pixels. Card
/// click and keyboard activation request compositor focus for the window;
/// Escape or backdrop click dismisses the panel.
pub struct OverviewPanel {
    shell: Entity<ShellApp>,
    window_id: WindowId,
    frame: Option<CapturedFrame>,
    unavailable: Option<String>,
}

impl OverviewPanel {
    pub fn new(
        shell: Entity<ShellApp>,
        window_id: WindowId,
        _identifier: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _ = cx;
        Self {
            shell,
            window_id,
            frame: None,
            unavailable: None,
        }
    }

    /// Show an explicit unavailable state on the card.
    fn set_unavailable(&mut self, reason: String, cx: &mut Context<Self>) {
        self.unavailable = Some(reason);
        self.frame = None;
        cx.notify();
    }
}

impl Render for OverviewPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.shell.read(cx).tokens().clone();
        let (ink, secondary) = materials::bar_inks(&tokens);
        let window_id = self.window_id.clone();
        let shell = self.shell.clone();

        // Backdrop click dismisses the panel. The card paints on top of the
        // backdrop, so clicks on the card area reach the card handler instead.
        let on_backdrop_click = {
            let shell = shell.clone();
            cx.listener(move |_, _, _, cx| {
                shell.update(cx, |app, cx| app.hide_overview(cx));
            })
        };

        // Escape dismisses the panel; Enter activates the captured window,
        // sending the same typed request as a card click.
        let on_key_down = {
            let shell = shell.clone();
            let window_id = window_id.clone();
            cx.listener(move |_, event: &gpui_kit::KeyDownEvent, _, cx| {
                let key = event.keystroke.key.as_str();
                if key == "Escape" {
                    shell.update(cx, |app, cx| app.hide_overview(cx));
                } else if key == "Enter" || key == " " || key == "space" {
                    let window_id = window_id.clone();
                    shell.update(cx, move |app, _| {
                        app.request_window(window_id.clone());
                    });
                }
            })
        };

        // Unavailable state: show an explicit message, no card.
        if let Some(reason) = &self.unavailable {
            let reason = reason.clone();
            return div()
                .size_full()
                .bg(materials::bar_background(&tokens))
                .on_mouse_down(MouseButton::Left, on_backdrop_click)
                .on_key_down(on_key_down)
                .child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .text_color(secondary)
                        .text_size(px(14.0))
                        .child("Overview unavailable")
                        .child(div().text_size(px(12.0)).child(reason.clone())),
                );
        }

        // Live frame: render the captured pixels in a card.
        if let Some(frame) = &self.frame {
            let image = match frame_to_render_image(frame) {
                Ok(image) => image,
                Err(_) => {
                    return div()
                        .size_full()
                        .bg(materials::bar_background(&tokens))
                        .on_mouse_down(MouseButton::Left, on_backdrop_click)
                        .on_key_down(on_key_down)
                        .child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .text_color(secondary)
                                .child("Failed to decode captured frame"),
                        );
                }
            };

            let on_card_click = {
                let shell = shell.clone();
                cx.listener(move |_, _, _, cx| {
                    let window_id = window_id.clone();
                    shell.update(cx, move |app, _| {
                        app.request_window(window_id.clone());
                    });
                })
            };

            let title = self.window_id.as_str().to_owned();

            return div()
                .size_full()
                .bg(materials::bar_background(&tokens))
                .on_mouse_down(MouseButton::Left, on_backdrop_click)
                .on_key_down(on_key_down)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .p_4()
                        .child(
                            div()
                                .w(px(440.))
                                .h(px(248.))
                                .bg(rgba(0x202938ff))
                                .border_1()
                                .border_color(rgba(0x465268ff))
                                .child(img(gpui_kit::ImageSource::Render(image)).size_full())
                                .on_mouse_down(MouseButton::Left, on_card_click)
                                .cursor_pointer(),
                        )
                        .child(
                            div()
                                .text_color(ink)
                                .text_size(px(14.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_color(secondary)
                                .text_size(px(12.0))
                                .child("Enter to activate • Escape to dismiss"),
                        ),
                );
        }

        // Waiting for the first capture frame.
        div()
            .size_full()
            .bg(materials::bar_background(&tokens))
            .on_mouse_down(MouseButton::Left, on_backdrop_click)
            .on_key_down(on_key_down)
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .text_color(secondary)
                    .text_size(px(14.0))
                    .child("Waiting for capture frame…"),
            )
    }
}

/// Settings panel surface.
///
/// Renders a Meniscus-styled settings window with a Wallpaper page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    Wallpaper,
    Appearance,
    Shell,
}

pub struct SettingsPanel {
    shell: Entity<ShellApp>,
    tokens: crate::theme::Tokens,
    page: SettingsPage,
    static_path_state: Entity<gpui_kit::component::input::InputState>,
    slideshow_folder_state: Entity<gpui_kit::component::input::InputState>,
    interval_state: Entity<gpui_kit::component::input::InputState>,
    dock_limit_state: Entity<gpui_kit::component::input::InputState>,
    bar_output_state: Entity<gpui_kit::component::input::InputState>,
    /// The pending wallpaper fit.
    wallpaper_fit: crate::services::wallpaper::WallpaperFit,
    /// The pending slideshow shuffle setting.
    wallpaper_shuffle: bool,
    /// The pending appearance settings.
    appearance: crate::services::shell_config::AppearanceSettings,
    /// The pending shell settings.
    shell_settings: crate::services::shell_config::ShellSettings,
    status: Option<String>,
    pending: bool,
    pending_browse_path: Option<String>,
    pending_bar_output: Option<String>,
}

impl SettingsPanel {
    pub fn new(
        shell: Entity<ShellApp>,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
        settings: crate::services::wallpaper::WallpaperSettings,
        config: crate::services::shell_config::ShellConfig,
        tokens: crate::theme::Tokens,
    ) -> Self {
        let static_path_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(settings.static_path.unwrap_or_default())
        });
        let slideshow_folder_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(settings.slideshow_folder.unwrap_or_default())
        });
        let interval_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(settings.interval_seconds.to_string())
        });
        let dock_limit_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(config.shell.dock_max_items.to_string())
        });
        let bar_output_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(config.shell.bar_output.clone().unwrap_or_default())
        });
        Self {
            shell,
            tokens,
            static_path_state,
            slideshow_folder_state,
            interval_state,
            dock_limit_state,
            bar_output_state,
            wallpaper_fit: settings.fit,
            wallpaper_shuffle: settings.shuffle,
            appearance: config.appearance,
            shell_settings: config.shell,
            status: None,
            pending: false,
            pending_browse_path: None,
            pending_bar_output: None,
            page: SettingsPage::Wallpaper,
        }
    }

    /// The pending configuration that the panel would apply.
    fn pending_config(&self) -> crate::services::shell_config::ShellConfig {
        crate::services::shell_config::ShellConfig {
            appearance: self.appearance,
            shell: self.shell_settings.clone(),
        }
    }

    /// Apply the pending configuration to the shell.
    fn apply_pending_config(&mut self, cx: &mut Context<Self>) {
        let config = self.pending_config();
        let shell = self.shell.clone();
        match shell.update(cx, |app, _| app.apply_shell_config(config)) {
            Ok(_) => {
                self.pending = true;
                self.status = Some("Applying...".to_owned());
            }
            Err(error) => {
                self.status = Some(format!("Error: {error}"));
            }
        }
        cx.notify();
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(path) = self.pending_browse_path.take() {
            self.slideshow_folder_state.update(cx, |state, cx| {
                state.set_value(path, window, cx);
            });
        }
        if let Some(output) = self.pending_bar_output.take() {
            self.bar_output_state.update(cx, |state, cx| {
                state.set_value(output, window, cx);
            });
        }
        let tokens = self.tokens.clone();
        let (ink, secondary) = materials::bar_inks(&tokens);

        let on_page_wallpaper = cx.listener(|panel, _, _, cx| {
            panel.page = SettingsPage::Wallpaper;
            panel.status = None;
            cx.notify();
        });
        let on_page_appearance = cx.listener(|panel, _, _, cx| {
            panel.page = SettingsPage::Appearance;
            panel.status = None;
            cx.notify();
        });
        let on_page_shell = cx.listener(|panel, _, _, cx| {
            panel.page = SettingsPage::Shell;
            panel.status = None;
            cx.notify();
        });

        let body: gpui_kit::AnyElement = match self.page {
            SettingsPage::Wallpaper => self.wallpaper_page(&tokens, cx).into_any_element(),
            SettingsPage::Appearance => self.appearance_page(&tokens, cx).into_any_element(),
            SettingsPage::Shell => self.shell_page(&tokens, cx).into_any_element(),
        };

        div()
            .size_full()
            .bg(materials::bar_background(&tokens))
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .text_color(ink)
                    .text_size(px(18.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Settings"),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .id("page-wallpaper")
                            .px_3()
                            .py_1()
                            .rounded(px(4.0))
                            .bg(if self.page == SettingsPage::Wallpaper {
                                materials::focus_color(&tokens)
                            } else {
                                materials::bar_background(&tokens)
                            })
                            .text_color(ink)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(on_page_wallpaper)
                            .child("Wallpaper"),
                    )
                    .child(
                        div()
                            .id("page-appearance")
                            .px_3()
                            .py_1()
                            .rounded(px(4.0))
                            .bg(if self.page == SettingsPage::Appearance {
                                materials::focus_color(&tokens)
                            } else {
                                materials::bar_background(&tokens)
                            })
                            .text_color(ink)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(on_page_appearance)
                            .child("Appearance"),
                    )
                    .child(
                        div()
                            .id("page-shell")
                            .px_3()
                            .py_1()
                            .rounded(px(4.0))
                            .bg(if self.page == SettingsPage::Shell {
                                materials::focus_color(&tokens)
                            } else {
                                materials::bar_background(&tokens)
                            })
                            .text_color(ink)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(on_page_shell)
                            .child("Shell"),
                    ),
            )
            .child(
                div()
                    .id("settings-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child(if self.pending {
                        "Applying...".to_owned()
                    } else {
                        self.status.clone().unwrap_or_else(|| "Ready".to_owned())
                    }),
            )
    }
}

impl SettingsPanel {
    /// The Wallpaper page. It owns the wallpaper path, folder, and interval.
    fn wallpaper_page(
        &mut self,
        tokens: &crate::theme::Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (ink, secondary) = materials::bar_inks(tokens);

        let on_browse = {
            cx.listener(move |_, _, _, cx| {
                let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Select slideshow folder".into()),
                });
                cx.spawn(async move |weak, cx| {
                    if let Ok(Ok(Some(paths))) = rx.await
                        && let Some(path) = paths.first()
                    {
                        let _ = weak.update(cx, |panel, cx| {
                            panel.pending_browse_path = Some(path.to_string_lossy().to_string());
                            cx.notify();
                        });
                    }
                })
                .detach();
            })
        };

        let on_apply_static = {
            let shell = self.shell.clone();
            let state = self.static_path_state.clone();
            cx.listener(move |panel, _, _, cx| {
                let path = state.read(cx).value().to_string();
                let fit = panel.wallpaper_fit;
                let _generation =
                    shell.update(cx, |app, _| app.apply_wallpaper_static_user_with(path, fit));
                panel.pending = true;
                panel.status = Some("Applying...".to_owned());
                cx.notify();
            })
        };

        let on_apply_slideshow = {
            let shell = self.shell.clone();
            let folder_state = self.slideshow_folder_state.clone();
            let interval_state = self.interval_state.clone();
            cx.listener(move |panel, _, _, cx| {
                let folder = folder_state.read(cx).value().to_string();
                let interval_str = interval_state.read(cx).value().to_string();
                let interval: u64 = interval_str.parse().unwrap_or(0);
                let fit = panel.wallpaper_fit;
                let shuffle = panel.wallpaper_shuffle;
                match shell.update(cx, |app, _| {
                    app.apply_wallpaper_slideshow_user_with(folder.clone(), interval, fit, shuffle)
                }) {
                    Ok(_) => {
                        panel.pending = true;
                        panel.status = Some("Applying...".to_owned());
                        cx.notify();
                    }
                    Err(error) => {
                        panel.status = Some(format!("Error: {error}"));
                        cx.notify();
                    }
                }
            })
        };

        let on_fit_fill = cx.listener(|panel, _, _, cx| {
            panel.wallpaper_fit = crate::services::wallpaper::WallpaperFit::Fill;
            cx.notify();
        });
        let on_fit_fit = cx.listener(|panel, _, _, cx| {
            panel.wallpaper_fit = crate::services::wallpaper::WallpaperFit::Fit;
            cx.notify();
        });
        let on_fit_cover = cx.listener(|panel, _, _, cx| {
            panel.wallpaper_fit = crate::services::wallpaper::WallpaperFit::Cover;
            cx.notify();
        });
        let on_fit_center = cx.listener(|panel, _, _, cx| {
            panel.wallpaper_fit = crate::services::wallpaper::WallpaperFit::Center;
            cx.notify();
        });

        let shuffle = self.wallpaper_shuffle;
        let on_toggle_shuffle = cx.listener(move |panel, _, _, cx| {
            panel.wallpaper_shuffle = !shuffle;
            cx.notify();
        });

        let (slideshow_active, slideshow_paused) = {
            let shell = self.shell.read(cx);
            (
                shell.wallpaper_slideshow_active(),
                shell.wallpaper_slideshow_paused(),
            )
        };
        let on_toggle_pause = {
            let shell = self.shell.clone();
            cx.listener(move |panel, _, _, cx| {
                let paused = shell.update(cx, |app, _| app.toggle_wallpaper_slideshow_pause());
                panel.status = Some(if paused {
                    "Slideshow paused".to_owned()
                } else {
                    "Slideshow resumed".to_owned()
                });
                cx.notify();
            })
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(13.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Wallpaper"),
            )
            .child(div().text_color(ink).text_size(px(12.0)).child("Fit:"))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(choice_button(
                        "fit-fill",
                        "Fill",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Fill,
                        on_fit_fill,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-fit",
                        "Fit",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Fit,
                        on_fit_fit,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-cover",
                        "Cover",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Cover,
                        on_fit_cover,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-center",
                        "Center",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Center,
                        on_fit_center,
                        ink,
                        tokens,
                    )),
            )
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(11.0))
                    .child("Fit and shuffle apply with the wallpaper action."),
            )
            .child(toggle_row(
                "Shuffle slideshow",
                self.wallpaper_shuffle,
                on_toggle_shuffle,
                ink,
                secondary,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Static path:"),
                    )
                    .child(gpui_kit::component::input::Input::new(&self.static_path_state).w_full())
                    .child(
                        div()
                            .id("apply-static")
                            .h(px(28.0))
                            .px_3()
                            .rounded(px(6.0))
                            .bg(materials::focus_color(tokens))
                            .text_color(ink)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(on_apply_static)
                            .child("Apply Static"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Slideshow folder:"),
                    )
                    .child(
                        gpui_kit::component::input::Input::new(&self.slideshow_folder_state)
                            .w_full(),
                    )
                    .child(
                        div()
                            .id("browse-slideshow")
                            .h(px(28.0))
                            .px_3()
                            .rounded(px(6.0))
                            .bg(materials::focus_color(tokens))
                            .text_color(ink)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(on_browse)
                            .child("Browse"),
                    )
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Interval (seconds):"),
                    )
                    .child(gpui_kit::component::input::Input::new(&self.interval_state).w_full())
                    .child(
                        div()
                            .id("apply-slideshow")
                            .h(px(28.0))
                            .px_3()
                            .rounded(px(6.0))
                            .bg(materials::focus_color(tokens))
                            .text_color(ink)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(on_apply_slideshow)
                            .child("Apply Slideshow"),
                    )
                    .child(if slideshow_active {
                        div()
                            .id("toggle-slideshow-pause")
                            .h(px(28.0))
                            .px_3()
                            .rounded(px(6.0))
                            .bg(materials::focus_color(tokens))
                            .text_color(ink)
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .on_click(on_toggle_pause)
                            .child(if slideshow_paused {
                                "Resume Slideshow"
                            } else {
                                "Pause Slideshow"
                            })
                    } else {
                        div()
                            .id("slideshow-pause-unavailable")
                            .text_color(secondary)
                            .text_size(px(12.0))
                            .child("Start a slideshow to enable pause and resume.")
                    }),
            )
    }

    /// The Appearance page. It owns the material preferences.
    fn appearance_page(
        &mut self,
        tokens: &crate::theme::Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (ink, secondary) = materials::bar_inks(tokens);
        let on_apply = cx.listener(|panel, _, _, cx| {
            panel.apply_pending_config(cx);
        });

        let reduced_transparency = self.appearance.reduced_transparency;
        let high_contrast = self.appearance.high_contrast;
        let power_saver = self.appearance.power_saver;
        let reduced_motion = self.appearance.reduced_motion;

        let on_toggle_reduced_transparency = cx.listener(move |panel, _, _, cx| {
            panel.appearance.reduced_transparency = !reduced_transparency;
            cx.notify();
        });
        let on_toggle_high_contrast = cx.listener(move |panel, _, _, cx| {
            panel.appearance.high_contrast = !high_contrast;
            cx.notify();
        });
        let on_toggle_power_saver = cx.listener(move |panel, _, _, cx| {
            panel.appearance.power_saver = !power_saver;
            cx.notify();
        });
        let on_toggle_reduced_motion = cx.listener(move |panel, _, _, cx| {
            panel.appearance.reduced_motion = !reduced_motion;
            cx.notify();
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(13.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Appearance"),
            )
            .child(toggle_row(
                "Reduced transparency",
                self.appearance.reduced_transparency,
                on_toggle_reduced_transparency,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "High contrast",
                self.appearance.high_contrast,
                on_toggle_high_contrast,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Power saver",
                self.appearance.power_saver,
                on_toggle_power_saver,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Reduced motion",
                self.appearance.reduced_motion,
                on_toggle_reduced_motion,
                ink,
                secondary,
            ))
            .child(
                div()
                    .id("apply-appearance")
                    .h(px(28.0))
                    .px_3()
                    .rounded(px(6.0))
                    .bg(materials::focus_color(tokens))
                    .text_color(ink)
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .on_click(on_apply)
                    .child("Apply Appearance"),
            )
    }

    /// The Shell page. It owns the bar layout choices.
    fn shell_page(
        &mut self,
        tokens: &crate::theme::Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (ink, secondary) = materials::bar_inks(tokens);
        let on_apply = cx.listener(|panel, _, _, cx| {
            let limit = panel.dock_limit_state.read(cx).value().trim().to_string();
            match limit.parse::<u32>() {
                Ok(value) => {
                    panel.shell_settings.dock_max_items = value;
                    let output = panel.bar_output_state.read(cx).value().trim().to_owned();
                    panel.shell_settings.bar_output = (!output.is_empty()).then_some(output);
                    panel.apply_pending_config(cx);
                }
                Err(_) => {
                    panel.status = Some("Error: the dock item limit must be a number".to_owned());
                    cx.notify();
                }
            }
        });

        let clock_24 = self.shell_settings.clock_format;
        let date_display = self.shell_settings.date_display;
        let on_clock_24 = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.clock_format =
                crate::services::shell_config::ClockFormat::TwentyFourHour;
            cx.notify();
        });
        let on_clock_12 = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.clock_format =
                crate::services::shell_config::ClockFormat::TwelveHour;
            cx.notify();
        });
        let on_date_short = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.date_display = crate::services::shell_config::DateDisplay::Short;
            cx.notify();
        });
        let on_date_long = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.date_display = crate::services::shell_config::DateDisplay::Long;
            cx.notify();
        });
        let on_date_hidden = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.date_display = crate::services::shell_config::DateDisplay::Hidden;
            cx.notify();
        });
        let _ = (clock_24, date_display);

        let (output_names, current_bar_output) = {
            let shell = self.shell.read(cx);
            (shell.output_names(), shell.current_bar_output())
        };
        let on_auto_output = cx.listener(|panel, _, _, cx| {
            panel.pending_bar_output = Some(String::new());
            panel.shell_settings.bar_output = None;
            cx.notify();
        });
        let mut output_buttons = div().flex().gap_2().child(choice_button(
            "bar-output-auto",
            "Automatic",
            self.shell_settings.bar_output.is_none(),
            on_auto_output,
            ink,
            tokens,
        ));
        for output in output_names {
            let selected = self.shell_settings.bar_output.as_deref() == Some(output.as_str());
            let output_for_click = output.clone();
            let on_output = cx.listener(move |panel, _, _, cx| {
                panel.pending_bar_output = Some(output_for_click.clone());
                panel.shell_settings.bar_output = Some(output_for_click.clone());
                cx.notify();
            });
            output_buttons = output_buttons.child(choice_button(
                &format!("bar-output-{output}"),
                &output,
                selected,
                on_output,
                ink,
                tokens,
            ));
        }

        let show_keyboard_layout = self.shell_settings.show_keyboard_layout;
        let show_volume = self.shell_settings.show_volume;
        let show_brightness = self.shell_settings.show_brightness;
        let show_battery = self.shell_settings.show_battery;
        let show_media = self.shell_settings.show_media;
        let show_tray = self.shell_settings.show_tray;
        let show_dock = self.shell_settings.show_dock;
        let show_launcher = self.shell_settings.show_launcher;
        let clipboard_history = self.shell_settings.clipboard_history;

        let on_toggle_keyboard_layout = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_keyboard_layout = !show_keyboard_layout;
            cx.notify();
        });
        let on_toggle_volume = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_volume = !show_volume;
            cx.notify();
        });
        let on_toggle_brightness = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_brightness = !show_brightness;
            cx.notify();
        });
        let on_toggle_battery = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_battery = !show_battery;
            cx.notify();
        });
        let on_toggle_media = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_media = !show_media;
            cx.notify();
        });
        let on_toggle_tray = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_tray = !show_tray;
            cx.notify();
        });
        let on_toggle_dock = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_dock = !show_dock;
            cx.notify();
        });
        let on_toggle_launcher = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_launcher = !show_launcher;
            cx.notify();
        });
        let on_toggle_clipboard_history = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.clipboard_history = !clipboard_history;
            cx.notify();
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(13.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Shell"),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(choice_button(
                        "clock-24",
                        "24-hour",
                        self.shell_settings.clock_format
                            == crate::services::shell_config::ClockFormat::TwentyFourHour,
                        on_clock_24,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "clock-12",
                        "12-hour",
                        self.shell_settings.clock_format
                            == crate::services::shell_config::ClockFormat::TwelveHour,
                        on_clock_12,
                        ink,
                        tokens,
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(choice_button(
                        "date-short",
                        "Short date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Short,
                        on_date_short,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "date-long",
                        "Long date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Long,
                        on_date_long,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "date-hidden",
                        "No date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Hidden,
                        on_date_hidden,
                        ink,
                        tokens,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Bar output (empty means automatic):"),
                    )
                    .child(gpui_kit::component::input::Input::new(&self.bar_output_state).w_full())
                    .child(output_buttons)
                    .child(
                        div()
                            .text_color(secondary)
                            .text_size(px(11.0))
                            .child(match current_bar_output {
                                Some(output) => format!("Current bar output: {output}."),
                                None => "Current bar output: pending.".to_owned(),
                            }),
                    )
                    .child(
                        div()
                            .text_color(secondary)
                            .text_size(px(11.0))
                            .child("If the selected output is unavailable, the bar uses the focused output and then a deterministic fallback."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Dock items (1-20):"),
                    )
                    .child(gpui_kit::component::input::Input::new(&self.dock_limit_state).w_full()),
            )
            .child(toggle_row(
                "Keyboard layout",
                self.shell_settings.show_keyboard_layout,
                on_toggle_keyboard_layout,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Volume",
                self.shell_settings.show_volume,
                on_toggle_volume,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Brightness",
                self.shell_settings.show_brightness,
                on_toggle_brightness,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Battery",
                self.shell_settings.show_battery,
                on_toggle_battery,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Media",
                self.shell_settings.show_media,
                on_toggle_media,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "System tray",
                self.shell_settings.show_tray,
                on_toggle_tray,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Dock",
                self.shell_settings.show_dock,
                on_toggle_dock,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Launcher button",
                self.shell_settings.show_launcher,
                on_toggle_launcher,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Clipboard history (in memory only)",
                self.shell_settings.clipboard_history,
                on_toggle_clipboard_history,
                ink,
                secondary,
            ))
            .child(
                div()
                    .id("apply-shell")
                    .h(px(28.0))
                    .px_3()
                    .rounded(px(6.0))
                    .bg(materials::focus_color(tokens))
                    .text_color(ink)
                    .text_size(px(12.0))
                    .cursor_pointer()
                    .on_click(on_apply)
                    .child("Apply Shell"),
            )
    }
}

/// Render one on/off setting row.
fn toggle_row(
    label: &str,
    value: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    ink: gpui_kit::Rgba,
    secondary: gpui_kit::Rgba,
) -> impl IntoElement {
    div()
        .id(format!("toggle-{label}"))
        .flex()
        .items_center()
        .justify_between()
        .px_2()
        .py_1()
        .rounded(px(4.0))
        .bg(rgba(0x00000000))
        .text_color(ink)
        .text_size(px(12.0))
        .cursor_pointer()
        .on_click(on_click)
        .child(label.to_owned())
        .child(
            div()
                .text_color(secondary)
                .text_size(px(12.0))
                .child(if value { "On" } else { "Off" }),
        )
}

/// Render one choice button.
fn choice_button(
    id: &str,
    label: &str,
    selected: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    ink: gpui_kit::Rgba,
    tokens: &crate::theme::Tokens,
) -> impl IntoElement {
    div()
        .id(id.to_owned())
        .px_3()
        .py_1()
        .rounded(px(4.0))
        .bg(if selected {
            materials::focus_color(tokens)
        } else {
            materials::bar_background(tokens)
        })
        .text_color(ink)
        .text_size(px(12.0))
        .cursor_pointer()
        .on_click(on_click)
        .child(label.to_owned())
}

/// Noninteractive background surface for wallpaper rendering.
pub struct BackgroundSurface {
    #[allow(dead_code)]
    image: Option<crate::services::wallpaper_runtime::DecodedWallpaper>,
    render_image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    image_size: Option<(u32, u32)>,
    fit: crate::services::wallpaper::WallpaperFit,
}

impl BackgroundSurface {
    #[allow(dead_code)]
    pub fn new(image: Option<crate::services::wallpaper_runtime::DecodedWallpaper>) -> Self {
        let render_image = image.as_ref().and_then(|img| {
            crate::services::wallpaper_runtime::wallpaper_to_render_image(img).ok()
        });
        let image_size = image.as_ref().map(|img| (img.width, img.height));
        Self {
            image,
            render_image,
            image_size,
            fit: crate::services::wallpaper::WallpaperFit::Fill,
        }
    }

    #[allow(dead_code)]
    pub fn set_image(
        &mut self,
        image: Option<crate::services::wallpaper_runtime::DecodedWallpaper>,
    ) {
        self.image = image.clone();
        self.render_image = image.as_ref().and_then(|img| {
            crate::services::wallpaper_runtime::wallpaper_to_render_image(img).ok()
        });
        self.image_size = image.as_ref().map(|img| (img.width, img.height));
    }

    pub fn set_render_image(
        &mut self,
        render_image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
        image_size: Option<(u32, u32)>,
    ) {
        self.render_image = render_image;
        self.image_size = image_size;
    }

    pub fn set_fit(&mut self, fit: crate::services::wallpaper::WallpaperFit) {
        self.fit = fit;
    }

    pub fn new_from_render_image(
        render_image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
        image_size: Option<(u32, u32)>,
        fit: crate::services::wallpaper::WallpaperFit,
    ) -> Self {
        Self {
            image: None,
            render_image,
            image_size,
            fit,
        }
    }
}

impl Render for BackgroundSurface {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = cx;
        if let Some(render_image) = &self.render_image {
            let source = gpui_kit::ImageSource::Render(render_image.clone());
            if self.fit == crate::services::wallpaper::WallpaperFit::Center
                && let Some((width, height)) = self.image_size
            {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(source).w(px(width as f32)).h(px(height as f32)));
            }
            return div().size_full().child(
                img(source)
                    .size_full()
                    .object_fit(wallpaper_object_fit(self.fit)),
            );
        }
        div().size_full()
    }
}

/// Map the persisted wallpaper fit to the GPUI image fit.
fn wallpaper_object_fit(fit: crate::services::wallpaper::WallpaperFit) -> gpui_kit::ObjectFit {
    match fit {
        crate::services::wallpaper::WallpaperFit::Fill => gpui_kit::ObjectFit::Fill,
        crate::services::wallpaper::WallpaperFit::Fit => gpui_kit::ObjectFit::Contain,
        crate::services::wallpaper::WallpaperFit::Cover => gpui_kit::ObjectFit::Cover,
        crate::services::wallpaper::WallpaperFit::Center => gpui_kit::ObjectFit::None,
    }
}

/// Find the display that matches a Hyprland monitor name.
///
/// GPUI derives the display UUID from the Wayland output name, so the same
/// name resolves to the same display on both sides.
fn display_for_output(
    displays: &[Rc<dyn PlatformDisplay>],
    name: &str,
) -> Option<Rc<dyn PlatformDisplay>> {
    let uuid = Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes());
    displays
        .iter()
        .find(|display| display.uuid().ok() == Some(uuid))
        .cloned()
}

/// Open the bar surface.
///
/// The window renders the application entity as its root. The open therefore
/// runs at the app level, outside an update of that entity.
fn open_bar_surface(entity: &Entity<ShellApp>, cx: &mut App) {
    let should_open = entity.update(cx, |shell, _| {
        shell.bar_open_pending = false;
        shell.bar_window.is_none() && shell.bar_target.is_some()
    });
    if !should_open {
        return;
    }

    let Some((options, display_id)) = entity.read(cx).bar_window_options(cx) else {
        eprintln!("rshell: the compositor reported no outputs; the bar stays closed");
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
            eprintln!(
                "rshell: bar opened on display_id={display_id:?} monitor={monitor_name:?} namespace={BAR_NAMESPACE} exclusive_zone={}",
                top_bar::BAR_HEIGHT
            );
        }
        Err(error) => {
            eprintln!("rshell: failed to open the bar surface: {error:#}");
        }
    }
}

/// Open the real bar. This is the normal launch path.
pub fn open_shell(cx: &mut App) {
    // The bar surface opens when the compositor reports its outputs. The
    // entity owns that decision, because the snapshot carries the output
    // scale that the layer surface needs.
    let _entity = cx.new(ShellApp::new);
}

/// Open the ordinary window. This is the smoke path.
pub fn open_smoke_window(cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(960.), px(120.)), cx)),
        titlebar: Some(gpui_kit::TitlebarOptions {
            title: Some("rshell".into()),
            ..Default::default()
        }),
        app_id: Some("rshell-smoke".to_owned()),
        ..Default::default()
    };

    if let Err(error) = gpui_kit::open_window(options, cx, |_, cx| cx.new(ShellApp::new)) {
        eprintln!("failed to open rshell window: {error:#}");
        std::process::exit(1);
    }
}

/// How long an OSD message stays on screen.
pub const OSD_DURATION: std::time::Duration = std::time::Duration::from_secs(2);

/// On-screen display message with its own expiration deadline.
///
/// Each new message gets a fresh deadline. A later message is never cleared
/// by the deadline of an earlier one.
#[derive(Default)]
pub struct OsdState {
    message: Option<String>,
    expires_at: Option<std::time::Instant>,
}

impl OsdState {
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Publish a message with a fresh deadline.
    pub fn set(&mut self, message: impl Into<String>) {
        self.message = Some(message.into());
        self.expires_at = Some(std::time::Instant::now() + OSD_DURATION);
    }

    /// Whether the current message passed its deadline.
    pub fn expired(&self, now: std::time::Instant) -> bool {
        match self.expires_at {
            Some(deadline) => now >= deadline,
            None => false,
        }
    }

    pub fn clear(&mut self) {
        self.message = None;
        self.expires_at = None;
    }
}

/// Runtime diagnostics window.
///
/// The view reads the shell's confirmed state on a short timer. It does not
/// probe the compositor or start any service. This keeps the report honest
/// and avoids extra I/O from a diagnostic window.
pub struct DiagnosticsView {
    shell: Entity<ShellApp>,
    tokens: crate::theme::Tokens,
    focus_handle: FocusHandle,
    /// Keeps the keyboard interception alive while the window is open.
    _key_subscription: Subscription,
}

impl DiagnosticsView {
    fn new(
        shell: Entity<ShellApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
        tokens: crate::theme::Tokens,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_view = cx.weak_entity();
        let focused = focus_handle.clone();
        let key_subscription = cx.intercept_keystrokes(move |event, window, cx| {
            if !focused.is_focused(window) {
                return;
            }
            if !event.keystroke.key.eq_ignore_ascii_case("escape")
                && !event.keystroke.key.eq_ignore_ascii_case("esc")
            {
                return;
            }
            let closed = weak_view
                .update(cx, |view, cx| view.request_close(cx))
                .unwrap_or(false);
            if closed {
                cx.stop_propagation();
            }
        });

        let weak_view = cx.weak_entity();
        cx.spawn(async move |_weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if weak_view.update(cx, |_view, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            shell,
            tokens,
            focus_handle,
            _key_subscription: key_subscription,
        }
    }

    fn request_close(&self, cx: &mut Context<Self>) -> bool {
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            shell.update(cx, |shell, cx| shell.close_diagnostics(cx));
        });
        true
    }
}

impl Focusable for DiagnosticsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DiagnosticsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.tokens.clone();
        let (ink, secondary) = materials::bar_inks(&tokens);
        let report = self.shell.read(cx).diagnostics_report();
        let accent = materials::to_rgba(tokens.accent_ink);

        let connection_color = match report.connection.availability {
            crate::services::diagnostics::Availability::Ready => ink,
            crate::services::diagnostics::Availability::Degraded
            | crate::services::diagnostics::Availability::Unavailable => accent,
            crate::services::diagnostics::Availability::Pending
            | crate::services::diagnostics::Availability::Disabled => secondary,
        };

        let mut outputs = div().flex().flex_col().gap_1();
        if report.outputs.is_empty() {
            outputs = outputs.child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child("No confirmed outputs"),
            );
        } else {
            for output in &report.outputs {
                let mut flags = Vec::new();
                if output.focused {
                    flags.push("focused");
                }
                if output.carries_bar {
                    flags.push("bar");
                }
                if output.stale {
                    flags.push("stale");
                }
                let width = output
                    .logical_width
                    .map(|width| format!("{width} logical px"))
                    .unwrap_or_else(|| "logical width pending".to_owned());
                outputs = outputs.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .bg(rgba(0x22222222))
                        .child(
                            div()
                                .text_color(ink)
                                .text_size(px(12.0))
                                .child(output.name.clone()),
                        )
                        .child(
                            div()
                                .text_color(secondary)
                                .text_size(px(11.0))
                                .child(format!("{width} • {}", flags.join(", "))),
                        ),
                );
            }
        }

        let mut features = div().flex().flex_col().gap_1();
        for feature in &report.features {
            let status_color = match feature.availability {
                crate::services::diagnostics::Availability::Ready => ink,
                crate::services::diagnostics::Availability::Degraded
                | crate::services::diagnostics::Availability::Unavailable => accent,
                crate::services::diagnostics::Availability::Pending
                | crate::services::diagnostics::Availability::Disabled => secondary,
            };
            features = features.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .bg(rgba(0x22222222))
                    .child(
                        div()
                            .flex_1()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child(feature.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(status_color)
                                    .text_size(px(11.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(feature.availability.label()),
                            )
                            .child(
                                div()
                                    .text_color(secondary)
                                    .text_size(px(11.0))
                                    .child(feature.detail.clone()),
                            ),
                    ),
            );
        }

        let mut failures = div().flex().flex_col().gap_1();
        if report.failures.is_empty() {
            failures = failures.child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child("No failed actions recorded"),
            );
        } else {
            for failure in &report.failures {
                failures = failures.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .bg(rgba(0x22222222))
                        .child(
                            div()
                                .text_color(ink)
                                .text_size(px(12.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(failure.action.clone()),
                        )
                        .child(
                            div()
                                .text_color(accent)
                                .text_size(px(11.0))
                                .child(failure.message.clone()),
                        ),
                );
            }
        }

        div()
            .size_full()
            .bg(materials::bar_background(&tokens))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(ink)
                    .text_size(px(18.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Diagnostics"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .bg(rgba(0x22222222))
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Compositor connection"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(connection_color)
                                    .text_size(px(11.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(report.connection.availability.label()),
                            )
                            .child(
                                div()
                                    .text_color(secondary)
                                    .text_size(px(11.0))
                                    .child(report.connection.detail.clone()),
                            ),
                    ),
            )
            .child(
                div()
                    .id("diagnostics-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(secondary)
                                    .text_size(px(13.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("Outputs"),
                            )
                            .child(outputs),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(secondary)
                                    .text_size(px(13.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("Features"),
                            )
                            .child(features),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(secondary)
                                    .text_size(px(13.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("Recent failed actions"),
                            )
                            .child(failures),
                    ),
            )
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(11.0))
                    .child("The report refreshes from confirmed runtime state • Escape closes"),
            )
    }
}

/// Clipboard history window.
///
/// The view keeps its selection in memory and uses the platform clipboard for
/// the copy action. Up and Down select entries, Enter copies the selected
/// entry, Delete clears the history, and Escape closes the window.
pub struct ClipboardHistoryView {
    shell: Entity<ShellApp>,
    tokens: crate::theme::Tokens,
    selected_index: usize,
    focus_handle: FocusHandle,
    /// Keeps the keyboard interception alive while the window is open.
    _key_subscription: Subscription,
}

/// Keyboard actions owned by the clipboard history window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClipboardKey {
    Down,
    Up,
    Enter,
    Escape,
    Clear,
}

impl ClipboardKey {
    fn from_key(key: &str) -> Option<Self> {
        match key.to_ascii_lowercase().as_str() {
            "down" | "arrowdown" => Some(Self::Down),
            "up" | "arrowup" => Some(Self::Up),
            "enter" | "return" => Some(Self::Enter),
            "escape" | "esc" => Some(Self::Escape),
            "delete" => Some(Self::Clear),
            _ => None,
        }
    }
}

impl ClipboardHistoryView {
    fn new(
        shell: Entity<ShellApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
        tokens: crate::theme::Tokens,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_view = cx.weak_entity();
        let focused = focus_handle.clone();
        let key_subscription = cx.intercept_keystrokes(move |event, window, cx| {
            if !focused.is_focused(window) {
                return;
            }
            let Some(key) = ClipboardKey::from_key(&event.keystroke.key) else {
                return;
            };
            let handled = weak_view
                .update(cx, |view, cx| view.handle_key(key, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        Self {
            shell,
            tokens,
            selected_index: 0,
            focus_handle,
            _key_subscription: key_subscription,
        }
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.shell.read(cx).clipboard_history().len();
        self.selected_index = next_selection_index(self.selected_index, len, delta);
    }

    fn copy_selected(&mut self, cx: &mut Context<Self>) {
        let index = self.selected_index;
        self.shell.update(cx, |shell, cx| {
            shell.copy_clipboard_entry(index, cx);
        });
    }

    fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.selected_index = 0;
        self.shell.update(cx, |shell, cx| {
            shell.clear_clipboard_history(cx);
        });
    }

    fn request_close(&self, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            shell.update(cx, |shell, cx| shell.close_clipboard_history(cx));
        });
    }

    fn handle_key(&mut self, key: ClipboardKey, cx: &mut Context<Self>) -> bool {
        match key {
            ClipboardKey::Down => self.move_selection(1, cx),
            ClipboardKey::Up => self.move_selection(-1, cx),
            ClipboardKey::Enter => self.copy_selected(cx),
            ClipboardKey::Escape => self.request_close(cx),
            ClipboardKey::Clear => self.clear_history(cx),
        }
        cx.notify();
        true
    }
}

impl Focusable for ClipboardHistoryView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ClipboardHistoryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.tokens.clone();
        let (ink, secondary) = materials::bar_inks(&tokens);
        let (entries, status, enabled) = {
            let shell = self.shell.read(cx);
            let entries: Vec<String> = shell
                .clipboard_history()
                .entries()
                .map(|entry| entry.preview(120))
                .collect();
            (
                entries,
                shell.clipboard_status().clone(),
                shell.clipboard_history_enabled(),
            )
        };
        if self.selected_index >= entries.len() {
            self.selected_index = entries.len().saturating_sub(1);
        }

        let mut list = div()
            .id("clipboard-history-list")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if !enabled {
            list = list.child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child("Clipboard history is disabled"),
            );
        } else if entries.is_empty() {
            list = list.child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child("No clipboard entries"),
            );
        }

        for (index, preview) in entries.iter().enumerate() {
            let selected = index == self.selected_index;
            let state = if selected {
                ControlState::Focused
            } else {
                ControlState::Resting
            };
            let (background, border, text) =
                materials::resolve_style(state, MaterialType::Utility, &tokens);
            let (hover_background, _, _) =
                materials::resolve_style(ControlState::Hovered, MaterialType::Utility, &tokens);
            let shell_entity = self.shell.clone();
            let on_copy = cx.listener(move |_view, _, _, cx| {
                shell_entity.update(cx, |shell, cx| {
                    shell.copy_clipboard_entry(index, cx);
                });
            });
            let mut row = div()
                .id(format!("clipboard-entry-{index}"))
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .flex()
                .items_center()
                .bg(background)
                .text_color(text)
                .text_size(px(13.0))
                .cursor_pointer()
                .hover(move |style| style.bg(hover_background))
                .on_click(on_copy)
                .child(preview.clone());
            if let Some(border) = border {
                row = row.border_1().border_color(border);
            }
            list = list.child(row);
        }

        let shell_entity = self.shell.clone();
        let on_clear = cx.listener(move |_view, _, _, cx| {
            shell_entity.update(cx, |shell, cx| {
                shell.clear_clipboard_history(cx);
            });
        });
        let clear_button = div()
            .id("clear-clipboard-history")
            .px_2()
            .py_1()
            .rounded(px(4.0))
            .bg(rgba(0x33333333))
            .text_color(ink)
            .text_size(px(12.0))
            .cursor_pointer()
            .on_click(on_clear)
            .child("Clear history");

        div()
            .size_full()
            .bg(materials::bar_background(&tokens))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(ink)
                    .text_size(px(18.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Clipboard History"),
            )
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(11.0))
                    .child(format!("{} entries • {}", entries.len(), status.label())),
            )
            .child(
                div().text_color(secondary).text_size(px(11.0)).child(
                    status
                        .detail()
                        .unwrap_or("Stored only in memory")
                        .to_owned(),
                ),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(secondary)
                            .text_size(px(11.0))
                            .child("Up/Down select • Enter copy • Delete clear • Escape close"),
                    )
                    .child(clear_button),
            )
    }
}

/// Simple notifications history view.
pub struct NotificationsView {
    shell: Entity<ShellApp>,
}

impl gpui_kit::Render for NotificationsView {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        let shell = self.shell.read(cx);
        let count = shell.notification_unread_count();
        let coord = shell.notification_coordinator.lock().unwrap();
        let entries: Vec<(String, String, String, u32)> = coord
            .state()
            .tracked_notifications()
            .map(|t| {
                (
                    t.notification.app_name().to_owned(),
                    t.notification.summary().to_owned(),
                    t.notification.body().to_owned(),
                    t.notification.id().serial(),
                )
            })
            .collect();
        drop(coord);
        let mut list = gpui_kit::div().flex().flex_col().gap_2();
        list = list.child(gpui_kit::div().child(format!("Unread: {}", count)));
        for (app, summary, body, serial) in &entries {
            list = list.child(
                gpui_kit::div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p(gpui_kit::px(4.0))
                    .bg(gpui_kit::rgba(0x22222222))
                    .rounded(gpui_kit::px(4.0))
                    .child(gpui_kit::div().child(format!("[{}] {}", app, summary)))
                    .child(
                        gpui_kit::div()
                            .text_size(gpui_kit::px(11.0))
                            .child(body.clone()),
                    ),
            );
            let shell_entity = self.shell.clone();
            let sid = *serial;
            let on_dismiss = cx.listener(move |_view, _, _, cx| {
                shell_entity.update(cx, |shell, _cx| {
                    let mut coord = shell.notification_coordinator.lock().unwrap();
                    let ids: Vec<_> = coord
                        .state()
                        .tracked_notifications()
                        .map(|t| t.notification.id().clone())
                        .collect();
                    for nid in ids {
                        if nid.serial() == sid {
                            coord.state_mut().close(
                                &nid,
                                crate::services::notification_state::CloseReason::DismissedByUser,
                            );
                        }
                    }
                });
                cx.notify();
            });
            list = list.child(
                gpui_kit::div()
                    .id(("dismiss", *serial))
                    .px_2()
                    .py_1()
                    .rounded(gpui_kit::px(4.0))
                    .bg(gpui_kit::rgba(0x33333333))
                    .cursor_pointer()
                    .on_click(on_dismiss)
                    .child("Dismiss"),
            );
        }
        let shell_entity = self.shell.clone();
        let on_mark_all = cx.listener(move |_view, _, _, cx| {
            shell_entity.update(cx, |shell, _cx| {
                shell
                    .notification_coordinator
                    .lock()
                    .unwrap()
                    .state_mut()
                    .mark_all_read();
            });
            cx.notify();
        });
        list = list.child(
            gpui_kit::div()
                .id("mark-all-read")
                .px_2()
                .py_1()
                .rounded(gpui_kit::px(4.0))
                .bg(gpui_kit::rgba(0x33333333))
                .cursor_pointer()
                .on_click(on_mark_all)
                .child("Mark all read"),
        );
        gpui_kit::div().size_full().p(gpui_kit::px(8.0)).child(list)
    }
}

/// Application launcher window.
///
/// The launcher lists the XDG desktop entries that the shell can launch. The
/// search field filters the list. Arrow keys move the selection, Enter starts
/// the selected entry, and Escape closes the window.
pub struct LauncherView {
    shell: Entity<ShellApp>,
    tokens: crate::theme::Tokens,
    search: Entity<gpui_kit::component::input::InputState>,
    query: String,
    selected_index: usize,
    /// Intercepts launcher keys before the text input consumes them.
    _key_subscription: Subscription,
}

/// The number of launcher rows that the window shows at once.
const LAUNCHER_ROWS: usize = 12;

/// One launcher row prepared for rendering.
#[derive(Clone, Debug)]
struct LauncherItem {
    id: String,
    name: String,
    icon_path: Option<std::path::PathBuf>,
}

/// Keyboard actions owned by the launcher window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LauncherKey {
    Down,
    Up,
    Enter,
    Escape,
}

impl LauncherKey {
    fn from_key(key: &str) -> Option<Self> {
        match key.to_ascii_lowercase().as_str() {
            "down" | "arrowdown" => Some(Self::Down),
            "up" | "arrowup" => Some(Self::Up),
            "enter" | "return" => Some(Self::Enter),
            "escape" | "esc" => Some(Self::Escape),
            _ => None,
        }
    }
}

/// Move a launcher selection with wrapping at both ends.
fn next_selection_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (current as isize + delta).rem_euclid(len as isize) as usize
}

/// Keep the selected launcher row inside the visible result window.
fn launcher_window_start(selected: usize, total: usize, rows: usize) -> usize {
    if total <= rows || rows == 0 {
        return 0;
    }
    selected
        .saturating_sub(rows / 2)
        .min(total.saturating_sub(rows))
}

impl LauncherView {
    pub fn new(
        shell: Entity<ShellApp>,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
        tokens: crate::theme::Tokens,
    ) -> Self {
        let search = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
        search.update(cx, |state, cx| {
            state.set_placeholder("Search applications", window, cx);
            state.focus(window, cx);
        });
        cx.subscribe(
            &search,
            |view, state, _event: &gpui_kit::component::input::InputEvent, cx| {
                view.query = state.read(cx).value().to_string();
                view.selected_index = 0;
                cx.notify();
            },
        )
        .detach();

        let key_subscription = {
            let weak_view = cx.weak_entity();
            let search_focus = search.read(cx).focus_handle(cx);
            cx.intercept_keystrokes(move |event, window, cx| {
                if !search_focus.is_focused(window) {
                    return;
                }
                let Some(key) = LauncherKey::from_key(&event.keystroke.key) else {
                    return;
                };
                let handled = weak_view
                    .update(cx, |view, cx| view.handle_key(key, cx))
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                }
            })
        };

        Self {
            shell,
            tokens,
            search,
            query: String::new(),
            selected_index: 0,
            _key_subscription: key_subscription,
        }
    }

    fn matching_items(&self, cx: &gpui_kit::App) -> Vec<LauncherItem> {
        self.shell
            .read(cx)
            .app_catalog()
            .search(&self.query)
            .into_iter()
            .map(|entry| LauncherItem {
                id: entry.id.clone(),
                name: entry.name.clone(),
                icon_path: entry.icon_path.clone(),
            })
            .collect()
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.matching_items(cx).len();
        self.selected_index = next_selection_index(self.selected_index, len, delta);
    }

    fn launch_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self
            .matching_items(cx)
            .get(self.selected_index)
            .map(|item| item.id.clone())
        else {
            return;
        };
        self.shell.update(cx, |shell, _cx| {
            shell.launch_desktop_entry(id);
        });
    }

    fn request_close(&self, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            shell.update(cx, |shell, cx| shell.close_launcher(cx));
        });
    }

    fn handle_key(&mut self, key: LauncherKey, cx: &mut Context<Self>) -> bool {
        match key {
            LauncherKey::Down => self.move_selection(1, cx),
            LauncherKey::Up => self.move_selection(-1, cx),
            LauncherKey::Enter => self.launch_selected(cx),
            LauncherKey::Escape => self.request_close(cx),
        }
        cx.notify();
        true
    }
}

impl gpui_kit::Render for LauncherView {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        let tokens = self.tokens.clone();
        let (ink, secondary) = materials::bar_inks(&tokens);
        let items = self.matching_items(cx);
        if self.selected_index >= items.len() {
            self.selected_index = items.len().saturating_sub(1);
        }
        let total = items.len();
        let window_start = launcher_window_start(self.selected_index, total, LAUNCHER_ROWS);

        let mut list = div()
            .id("launcher-list")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        if items.is_empty() {
            list = list.child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child("No matching application"),
            );
        }
        for (index, item) in items
            .into_iter()
            .enumerate()
            .skip(window_start)
            .take(LAUNCHER_ROWS)
        {
            let selected = index == self.selected_index;
            let state = if selected {
                ControlState::Focused
            } else {
                ControlState::Resting
            };
            let (background, border, text) =
                materials::resolve_style(state, MaterialType::Utility, &tokens);
            let (hover_background, _, _) =
                materials::resolve_style(ControlState::Hovered, MaterialType::Utility, &tokens);
            let shell_entity = self.shell.clone();
            let entry_id = item.id.clone();
            let on_launch = cx.listener(move |_view, _, _, cx| {
                shell_entity.update(cx, |shell, _cx| {
                    shell.launch_desktop_entry(entry_id.clone());
                });
                cx.notify();
            });

            let icon: gpui_kit::AnyElement = if let Some(path) = item.icon_path {
                gpui_kit::img(gpui_kit::ImageSource::from(path))
                    .size(px(28.0))
                    .object_fit(gpui_kit::ObjectFit::Contain)
                    .into_any_element()
            } else {
                let initial = item
                    .name
                    .chars()
                    .next()
                    .map(|character| character.to_ascii_uppercase())
                    .unwrap_or('?');
                div()
                    .size(px(28.0))
                    .rounded(px(6.0))
                    .bg(rgba(0x00000018))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child(initial.to_string())
                    .into_any_element()
            };

            let mut row = div()
                .id(format!("launch-{}", item.id))
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .flex()
                .items_center()
                .gap_2()
                .bg(background)
                .text_color(text)
                .text_size(px(13.0))
                .cursor_pointer()
                .hover(move |style| style.bg(hover_background))
                .on_click(on_launch)
                .child(icon)
                .child(item.name);
            if let Some(border) = border {
                row = row.border_1().border_color(border);
            }
            list = list.child(row);
        }

        div()
            .size_full()
            .bg(materials::bar_background(&tokens))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(ink)
                    .text_size(px(18.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Apps"),
            )
            .child(gpui_kit::component::input::Input::new(&self.search).w_full())
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(11.0))
                    .child(if total == 1 {
                        "1 application".to_owned()
                    } else {
                        format!("{total} applications")
                    }),
            )
            .child(list)
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(11.0))
                    .child("Up/Down select • Enter launch • Escape close"),
            )
    }
}

#[cfg(test)]
#[path = "app/scenario_tests.rs"]
mod scenario_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_selection_wraps_at_both_ends() {
        assert_eq!(next_selection_index(0, 3, 1), 1);
        assert_eq!(next_selection_index(2, 3, 1), 0);
        assert_eq!(next_selection_index(0, 3, -1), 2);
        assert_eq!(next_selection_index(0, 0, 1), 0);
    }

    #[test]
    fn launcher_window_keeps_the_selection_visible() {
        assert_eq!(launcher_window_start(0, 30, 12), 0);
        assert_eq!(launcher_window_start(6, 30, 12), 0);
        assert_eq!(launcher_window_start(7, 30, 12), 1);
        assert_eq!(launcher_window_start(29, 30, 12), 18);
        assert_eq!(launcher_window_start(4, 8, 12), 0);
    }

    #[test]
    fn launcher_keys_are_normalized() {
        assert_eq!(LauncherKey::from_key("Down"), Some(LauncherKey::Down));
        assert_eq!(LauncherKey::from_key("arrowup"), Some(LauncherKey::Up));
        assert_eq!(LauncherKey::from_key("ENTER"), Some(LauncherKey::Enter));
        assert_eq!(LauncherKey::from_key("Escape"), Some(LauncherKey::Escape));
        assert_eq!(LauncherKey::from_key("a"), None);
    }

    #[test]
    fn clipboard_keys_are_normalized() {
        assert_eq!(ClipboardKey::from_key("Down"), Some(ClipboardKey::Down));
        assert_eq!(ClipboardKey::from_key("arrowup"), Some(ClipboardKey::Up));
        assert_eq!(ClipboardKey::from_key("ENTER"), Some(ClipboardKey::Enter));
        assert_eq!(ClipboardKey::from_key("Escape"), Some(ClipboardKey::Escape));
        assert_eq!(ClipboardKey::from_key("Delete"), Some(ClipboardKey::Clear));
        assert_eq!(ClipboardKey::from_key("a"), None);
    }

    #[test]
    fn osd_message_has_its_own_deadline() {
        let mut osd = OsdState::default();
        assert!(osd.message().is_none());
        assert!(!osd.expired(std::time::Instant::now()));

        osd.set("first");
        assert_eq!(osd.message(), Some("first"));
        let first_deadline = osd.expires_at.expect("deadline");
        assert!(!osd.expired(std::time::Instant::now()));

        // A new message replaces the old one and gets a fresh deadline.
        std::thread::sleep(std::time::Duration::from_millis(2));
        osd.set("second");
        let second_deadline = osd.expires_at.expect("deadline");
        assert!(second_deadline > first_deadline);
        assert_eq!(osd.message(), Some("second"));
    }

    #[test]
    fn expired_osd_is_cleared() {
        let mut osd = OsdState::default();
        osd.set("gone");
        osd.clear();
        assert!(osd.message().is_none());
        assert!(!osd.expired(std::time::Instant::now()));
    }

    #[test]
    fn osd_duration_is_two_seconds() {
        assert_eq!(OSD_DURATION, std::time::Duration::from_secs(2));
    }
}
