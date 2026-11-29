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
use std::collections::{BTreeSet, HashMap};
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
use crate::capture::{CaptureController, CaptureOptions, CaptureStatus, frame_to_render_image};
use crate::domain::{Action, ActionResult, SessionGeneration, ShellState, WindowId, WorkspaceId};
use crate::services::output_router::OutputRouter;
use crate::services::overview_state::OverviewCoordinator;
use crate::services::session::{Session, SessionConfig, SessionUpdate};
use crate::services::state_sync::{
    ConnectionStatus, SessionAvailability, apply_event, apply_monitors, apply_snapshot,
};
use crate::theme::{ControlState, MaterialType, Tokens, materials};

pub(crate) mod bar_tooltip;
mod dock;
pub(crate) mod emerge;
mod settings;
pub(crate) mod system_menu;
mod toast;
mod workspace_drag;
use crate::top_bar;
use settings::SettingsPanel;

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

#[derive(Clone, Copy, PartialEq)]
struct WallpaperOutput {
    display_id: DisplayId,
    bounds: Bounds<gpui_kit::Pixels>,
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
        let dismiss_outside = matches!(&options.kind, gpui_kit::WindowKind::LayerShell(layer)
            if layer.layer == layer_shell::Layer::Overlay
                && layer.keyboard_interactivity == layer_shell::KeyboardInteractivity::Exclusive);
        match cx.open_window(options, build_root_view) {
            Ok(handle) => {
                let handle = AnyWindowHandle::from(handle);
                shell.update(cx, |shell, cx| {
                    if dismiss_outside {
                        shell.watch_outside_click(handle, cx);
                    }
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
    overview_panel: Option<AnyWindowHandle>,
    overview_panel_entity: Option<Entity<OverviewPanel>>,
    overview_window_request: Option<DeferredWindowRequest>,
    settings_window: Option<AnyWindowHandle>,
    settings_entity: Option<Entity<SettingsPanel>>,
    /// The pending Settings window request, if any.
    settings_window_request: Option<DeferredWindowRequest>,
    popup_backdrops: HashMap<AnyWindowHandle, crate::services::popup_backdrop::PopupBackdrop>,
    system_menu_window: Option<AnyWindowHandle>,
    system_menu_request: Option<DeferredWindowRequest>,
    system_scroll: system_menu::SystemScroll,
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
    display_brightness: std::collections::BTreeMap<String, Result<u8, String>>,
    keyboard_layout: Option<String>,
    keyboard_switch_pending: bool,
    device_state: crate::services::device_state::DeviceServiceState,
    network_status: crate::services::network::NetworkStatus,
    weather: Option<crate::services::weather::Reading>,
    lock_keys: [bool; 2],
    keep_awake: Option<zbus::zvariant::OwnedFd>,
    keep_awake_pending: bool,
    night_light: Option<crate::services::night_light::NightLight>,
    night_light_status: Option<crate::services::night_light::Status>,
    night_light_generation: u64,
    night_light_schedule_target: Option<bool>,
    control_feedback: system_menu::ControlFeedback,
    volume_worker: Option<crate::services::volume_worker::VolumeWorker>,
    osd: OsdState,
    command_feedback_until: Option<std::time::Instant>,
    backlight_worker: Option<crate::services::backlight_worker::BacklightWorker>,
    battery_worker: Option<crate::services::battery_worker::BatteryWorker>,
    media_worker: Option<crate::services::mpris_worker::MediaWorker>,
    tray_menu: Option<system_menu::TrayMenu>,
    tray_menu_request: u64,
    tray_images: std::collections::BTreeMap<
        crate::services::tray_dock_state::TrayItemIdentity,
        std::sync::Arc<gpui_kit::RenderImage>,
    >,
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
    next_launch_id: u64,
    pending_picker_launch: Option<u64>,
    /// The launcher window, when it is open.
    launcher_window: Option<AnyWindowHandle>,
    launcher_entity: Option<Entity<LauncherView>>,
    /// The pending launcher window request, if any.
    launcher_window_request: Option<DeferredWindowRequest>,
    /// The running applications, grouped for the dock.
    dock_apps: Vec<crate::services::dock::DockApp>,
    dock_window: Option<AnyWindowHandle>,
    dock_request: Option<DeferredWindowRequest>,
    dock_target: Option<(DisplayId, u32, dock::Surface, bool)>,
    dock_reveal: dock::EdgeReveal,
    /// The accepted shell configuration. It owns the appearance preferences and
    /// the bar layout choices.
    shell_config: crate::services::shell_config::ShellConfig,
    /// The runtime that persists configuration updates off the UI thread.
    shell_config_runtime: crate::services::shell_config::ShellConfigRuntime,
    keyboard_name: Option<String>,
    last_notification_revision: u64,
    last_notification_arrival: u64,
    notification_toast: Option<toast::Toast>,
    toast_window: Option<AnyWindowHandle>,
    toast_request: Option<DeferredWindowRequest>,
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
    /// Capture instance counter, incremented on every capture start or
    /// retarget. The poller captures this value at spawn time and rejects
    /// frames and statuses from replaced workers.
    capture_instance: u64,
    bar_window: Option<AnyWindowHandle>,
    bar_tooltip: bar_tooltip::BarTooltip,
    workspace_drag: workspace_drag::WorkspaceDrag,
    bar_target: Option<BarTarget>,
    /// Background wallpaper surfaces, keyed by output name.
    background_surfaces: std::collections::BTreeMap<
        String,
        (AnyWindowHandle, Entity<BackgroundSurface>, WallpaperOutput),
    >,
    /// The currently displayed wallpaper image.
    background_image: Option<crate::services::wallpaper_runtime::DecodedWallpaper>,
    wallpaper_border_queued: bool,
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

        // If the compositor closes a popup, also release its outside-click
        // surfaces. This can happen when the popup's output is removed.
        let weak = cx.weak_entity();
        cx.on_window_closed(move |cx, id| {
            let weak = weak.clone();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |shell, cx| {
                    let popup = [
                        shell.system_menu_window,
                        shell.launcher_window,
                        shell.clipboard_window,
                        shell.overview_panel,
                    ]
                    .into_iter()
                    .flatten()
                    .find(|popup| popup.window_id() == id);
                    if shell
                        .toast_window
                        .is_some_and(|window| window.window_id() == id)
                    {
                        shell.close_notification_toast(cx);
                    }
                    if let Some(popup) = popup {
                        shell.dismiss_popup(popup, cx);
                    }
                });
            });
        })
        .detach();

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

        // The workspace toggle also works on empty workspaces, where Hyprland
        // emits no changefloatingmode event.
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            let mode_dir = std::path::PathBuf::from(runtime).join("hypr-float-ws");
            cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    if weak
                        .update(cx, |shell, cx| shell.sync_dock(&mode_dir, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }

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
                        shell.sync_night_light_schedule(cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |weak, cx| {
            let mut next_weather = None;
            loop {
                let Ok((show_weather, show_lock_keys)) = weak.update(cx, |shell, _| {
                    (
                        shell.shell_config.shell.show_weather,
                        shell.shell_config.shell.show_lock_keys,
                    )
                }) else {
                    break;
                };
                let now = std::time::Instant::now();
                let fetch_weather = show_weather && next_weather.is_none_or(|next| now >= next);
                let executor = cx.background_executor().clone();
                if fetch_weather {
                    next_weather = Some(now + Duration::from_secs(15 * 60));
                    let entity = weak.clone();
                    let fetch = executor.spawn(async { crate::services::weather::fetch() });
                    cx.spawn(async move |cx| {
                        let weather = fetch.await;
                        let _ = entity.update(cx, |shell, cx| {
                            if shell.shell_config.shell.show_weather && shell.weather != weather {
                                shell.weather = weather;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                } else if !show_weather {
                    next_weather = None;
                }
                if show_lock_keys {
                    let active = executor
                        .spawn(async { crate::services::lock_keys::active() })
                        .await;
                    let _ = weak.update(cx, |shell, cx| {
                        if shell.lock_keys != active {
                            shell.lock_keys = active;
                            cx.notify();
                        }
                    });
                }
                executor.timer(Duration::from_secs(1)).await;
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
            let border_cleanup = shell
                .availability
                .command_session()
                .filter(|_| shell.wallpaper_border_queued)
                .map(|session| shell.session.clear_wallpaper_border(session));
            async move {
                if let Some(cleanup) = border_cleanup {
                    cleanup.await;
                }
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

            let network_updates = crate::services::network::watch();
            let network_shell = weak.clone();
            cx.spawn(async move |cx| {
                while let Ok(status) = network_updates.recv().await {
                    if network_shell.update(cx, |shell, cx| {
                        shell.network_status = status;
                        cx.notify();
                    }).is_err() {
                        break;
                    }
                }
            }).detach();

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
                    // Poll the shell configuration runtime (non-blocking).
                    shell.poll_shell_config_result(cx);
                    // Poll volume worker (non-blocking).
                    if let Some(worker) = &shell.volume_worker {
                        while let Ok(result) = worker.result_rx.try_recv() {
                            let adjusted = matches!(&result, crate::services::volume_worker::VolumeResult::Adjusted(_));
                            match result {
                                crate::services::volume_worker::VolumeResult::Reading(r)
                                | crate::services::volume_worker::VolumeResult::Adjusted(r) => {
                                    let pct = r.percentage();
                                    let changed = shell.device_state.volumes().next()
                                        .is_some_and(|volume| volume.volume != pct || volume.is_muted() != r.muted);
                                    shell
                                        .device_state
                                        .set_volume("@DEFAULT_AUDIO_SINK@".to_owned(), pct);
                                    shell
                                        .device_state
                                        .set_muted("@DEFAULT_AUDIO_SINK@", r.muted);
                                    if adjusted || changed {
                                        shell.control_feedback.show_volume(std::time::Instant::now());
                                    }
                                    shell.volume_error = None;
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
                                crate::services::tray_worker::TrayResult::RegistrationFailed(error) => {
                                    shell.tray_status = crate::services::diagnostics::RuntimeStatus::Unavailable(error);
                                    cx.notify();
                                }
                                crate::services::tray_worker::TrayResult::Items(items) => {
                                    shell.tray_dock.clear_trays();
                                    shell.tray_images.clear();
                                    for item in &items {
                                        if let Some((width, height, bytes)) = &item.pixmap
                                            && let Some(pixels) = image::RgbaImage::from_raw(*width, *height, bytes.clone())
                                        {
                                            shell.tray_images.insert(item.identity(), std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(pixels)])));
                                        }
                                        shell.tray_dock.register_tray(
                                            crate::services::status_notifier::to_tray_entry(item),
                                        );
                                    }
                                    cx.notify();
                                }
                                crate::services::tray_worker::TrayResult::Menu(request, result) => {
                                    if request == shell.tray_menu_request && let Some(menu) = &mut shell.tray_menu {
                                        menu.items = Some(result);
                                        cx.notify();
                                    }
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
                            crate::services::app_launcher::LauncherResult::Started { id, request, .. } => {
                                let name = shell
                                    .app_catalog
                                    .get(&id)
                                    .map(|entry| entry.name.clone())
                                    .unwrap_or_else(|| id.clone());
                                shell.osd.set(format!("Launched {name}"));
                                if shell.pending_picker_launch == Some(request) {
                                    shell.close_launcher(cx);
                                }
                                cx.notify();
                            }
                            crate::services::app_launcher::LauncherResult::Failed { id, message, request } => {
                                if shell.pending_picker_launch == Some(request) {
                                    shell.pending_picker_launch = None;
                                }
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
                                            discharging: r.discharging,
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
                            let adjusted = matches!(&result, crate::services::backlight_worker::BacklightResult::Adjusted(_));
                            match result {
                                crate::services::backlight_worker::BacklightResult::Reading(d)
                                | crate::services::backlight_worker::BacklightResult::Adjusted(d) =>
                                {
                                    let pct = d.percentage();
                                    if adjusted || shell.brightness_level.is_some_and(|previous| previous != pct) {
                                        shell.control_feedback.show_brightness(std::time::Instant::now());
                                    }
                                    shell.brightness_level = Some(pct);
                                    shell.brightness_error = None;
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
                                crate::services::backlight_worker::BacklightResult::Output { name, value } => {
                                    if shell.output_router.outputs().any(|output| output.name() == name) {
                                        shell.display_brightness.insert(name, value);
                                        cx.notify();
                                    }
                                }
                            }
                        }
                    }
                    // Clear OSD when its own deadline passes.
                    let now = std::time::Instant::now();
                    if shell.control_feedback.expire(now) {
                        cx.notify();
                    }
                    if shell.osd.expired(now) {
                        shell.osd.clear();
                        cx.notify();
                    }
                    if shell.command_feedback_until.is_some_and(|until| std::time::Instant::now() >= until) {
                        shell.command_feedback_until = None;
                        cx.notify();
                    }
                    // Detect notification changes.
                    let current_rev = shell
                        .notification_coordinator
                        .lock()
                        .unwrap()
                        .state()
                        .revision();
                    shell.sync_notification_toast(current_rev, cx);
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
                            shell.sync_wallpaper_accent();
                            shell.reconcile_background_surfaces(cx);
                            cx.notify();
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
            overview_panel: None,
            overview_panel_entity: None,
            overview_window_request: None,
            settings_window: None,
            settings_entity: None,
            settings_window_request: None,
            popup_backdrops: HashMap::new(),
            system_menu_window: None,
            system_menu_request: None,
            system_scroll: system_menu::SystemScroll::default(),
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
            display_brightness: Default::default(),
            keyboard_layout: None,
            keyboard_switch_pending: false,
            device_state: crate::services::device_state::DeviceServiceState::new(),
            network_status: crate::services::network::NetworkStatus::default(),
            weather: None,
            lock_keys: [false; 2],
            keep_awake: None,
            keep_awake_pending: false,
            night_light: None,
            night_light_status: None,
            night_light_generation: 0,
            night_light_schedule_target: None,
            control_feedback: system_menu::ControlFeedback::default(),
            volume_worker: None,
            osd: OsdState::default(),
            command_feedback_until: None,
            backlight_worker: None,
            battery_worker: None,
            media_worker: None,
            tray_worker: None,
            tray_menu: None,
            tray_menu_request: 0,
            tray_images: Default::default(),
            tray_status: crate::services::diagnostics::RuntimeStatus::Pending,
            tray_dock: crate::services::tray_dock_state::TrayDockState::new(),
            app_catalog: crate::services::app_launcher::AppCatalog::default(),
            launcher_catalog_loaded: false,
            launcher_worker: None,
            next_launch_id: 0,
            pending_picker_launch: None,
            launcher_window: None,
            launcher_entity: None,
            launcher_window_request: None,
            dock_apps: Vec::new(),
            dock_window: None,
            dock_request: None,
            dock_target: None,
            dock_reveal: dock::EdgeReveal::default(),
            shell_config: shell_config.clone(),
            shell_config_runtime,
            keyboard_name: None,
            last_notification_revision: 0,
            last_notification_arrival: 0,
            notification_toast: None,
            toast_window: None,
            toast_request: None,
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
            capture_instance: 0,
            bar_window: None,
            bar_tooltip: Default::default(),
            workspace_drag: workspace_drag::WorkspaceDrag::default(),
            bar_target: None,
            background_surfaces: std::collections::BTreeMap::new(),
            background_image: None,
            wallpaper_border_queued: false,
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
        self.command_feedback_until
            .filter(|until| std::time::Instant::now() < *until)
            .and(self.coordinator.last_error())
    }

    /// The workspace whose last request failed.
    pub fn failed_workspace(&self) -> Option<WorkspaceId> {
        self.command_error()?;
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
            self.command_feedback_until = Some(std::time::Instant::now() + OSD_DURATION);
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
        self.request_window_action(id, false)
    }

    fn request_window_action(&mut self, id: WindowId, toggle_dock: bool) -> bool {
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

        match self.session.activate_window(
            runtime_session,
            request.id,
            id.as_str().to_owned(),
            toggle_dock,
        ) {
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
    pub(crate) fn toggle_overview(
        &mut self,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        if self.overview.state().is_visible() || self.overview_window_request.is_some() {
            if anchor.is_none()
                || !emerge::retract::<OverviewPanel>(
                    self.overview_panel,
                    true,
                    self.tokens.preferences.reduced_motion,
                    cx,
                )
            {
                self.hide_overview(cx);
            }
        } else {
            self.open_overview_panel(cx, anchor);
        }
    }

    fn dismiss_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.system_menu_window == Some(popup) {
            self.close_system_menu(cx);
        } else if self.clipboard_window == Some(popup) {
            self.close_clipboard_history(cx);
        } else if self.launcher_window == Some(popup) {
            self.close_launcher(cx);
        } else if self.overview_panel == Some(popup) {
            self.hide_overview(cx);
        } else if self.settings_window == Some(popup) {
            self.close_settings(cx);
        } else if self.diagnostics_window == Some(popup) {
            self.close_diagnostics(cx);
        }
    }

    fn retract_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.launcher_window == Some(popup) {
            self.retract_launcher(false, cx);
        } else if self.system_menu_window == Some(popup) {
            self.retract_system_menu(false, cx);
        } else {
            let reduced = self.tokens.preferences.reduced_motion;
            let retracting = if self.clipboard_window == Some(popup) {
                emerge::retract::<ClipboardHistoryView>(Some(popup), false, reduced, cx)
            } else if self.overview_panel == Some(popup) {
                emerge::retract::<OverviewPanel>(Some(popup), false, reduced, cx)
            } else if self.settings_window == Some(popup) {
                emerge::retract::<SettingsPanel>(Some(popup), false, reduced, cx)
            } else if self.diagnostics_window == Some(popup) {
                emerge::retract::<DiagnosticsView>(Some(popup), false, reduced, cx)
            } else {
                false
            };
            if !retracting {
                self.dismiss_popup(popup, cx);
            }
        }
    }

    fn watch_outside_click(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        match crate::services::popup_backdrop::PopupBackdrop::start() {
            Ok((backdrop, events)) => {
                self.popup_backdrops.insert(popup, backdrop);
                cx.spawn(async move |weak, cx| {
                    while events.recv().await.is_ok() {
                        if weak
                            .update(cx, |shell, cx| shell.retract_popup(popup, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => eprintln!("rshell: failed to start popup backdrop: {error:#}"),
        }
    }

    fn remove_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        self.popup_backdrops.remove(&popup);
        let _ = popup.update(cx, |_, window, _| window.remove_window());
    }

    fn configure_frost_overlay(
        &self,
        options: &mut WindowOptions,
        namespace: &str,
        display_id: Option<DisplayId>,
        from_bar: bool,
    ) {
        options.display_id = display_id;
        options.titlebar = None;
        options.window_background = materials::glass_window_background(&self.tokens);
        let (anchor, margin) = if from_bar {
            (
                layer_shell::Anchor::TOP | layer_shell::Anchor::RIGHT,
                Some((px(8.), px(12.), px(0.), px(0.))),
            )
        } else {
            (layer_shell::Anchor::empty(), None)
        };
        options.kind = gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
            namespace: namespace.to_owned(),
            layer: layer_shell::Layer::Overlay,
            anchor,
            exclusive_zone: None,
            exclusive_edge: None,
            margin,
            keyboard_interactivity: layer_shell::KeyboardInteractivity::Exclusive,
        });
    }

    fn overlay_motion(
        &self,
        options: &mut WindowOptions,
        namespace: &str,
        display_id: Option<DisplayId>,
        right_aligned: bool,
        anchor: Option<emerge::OverlayAnchor>,
    ) -> emerge::Emerge {
        if self.availability.command_session().is_none() {
            return emerge::Emerge::settled();
        }
        self.configure_frost_overlay(options, namespace, display_id, right_aligned);
        options.window_background = WindowBackgroundAppearance::Transparent;
        anchor.map_or_else(|| emerge::Emerge::new(None), |anchor| anchor.place(options))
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
    pub(crate) fn toggle_clipboard_history(
        &mut self,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        if self.clipboard_window.is_some() || self.clipboard_window_request.is_some() {
            if anchor.is_none()
                || !emerge::retract::<ClipboardHistoryView>(
                    self.clipboard_window,
                    true,
                    self.tokens.preferences.reduced_motion,
                    cx,
                )
            {
                self.close_clipboard_history(cx);
            }
        } else if self.clipboard_history_enabled() {
            self.show_clipboard_history(anchor, cx);
        } else {
            self.osd.set("Clipboard history is disabled");
        }
    }

    /// Show the clipboard history window.
    fn show_clipboard_history(
        &mut self,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        if self.availability.command_session().is_some() {
            if self.overview_visible() || self.overview_window_request.is_some() {
                self.hide_overview(cx);
            }
            self.close_launcher(cx);
        }
        self.close_system_menu(cx);
        self.close_clipboard_history(cx);
        let request = DeferredWindowRequest::new();
        self.clipboard_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let mut options = WindowOptions {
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
        let motion = self.overlay_motion(
            &mut options,
            "rshell-clipboard",
            self.bar_target.as_ref().map(|target| target.display_id),
            true,
            anchor,
        );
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
                        motion,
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

    fn retract_clipboard_history(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.clipboard_window {
            self.retract_popup(window, cx);
        }
    }

    /// Close the clipboard history window.
    fn close_clipboard_history(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.clipboard_window_request.take() {
            request.cancel();
        }
        if let Some(window) = self.clipboard_window.take() {
            self.remove_popup(window, cx);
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

    fn refresh_display_brightness(&mut self) {
        if !self.shell_config.shell.show_brightness {
            return;
        }
        let outputs: Vec<_> = self
            .output_router
            .outputs()
            .map(|output| output.name().to_owned())
            .collect();
        self.display_brightness
            .retain(|name, _| outputs.contains(name));
        if let Some(worker) = &self.backlight_worker {
            let _ = worker
                .cmd_tx
                .send(crate::services::backlight_worker::BacklightCommand::ReadOutputs(outputs));
        }
    }

    fn adjust_display_brightness(&mut self, output: &str, steps: i8) {
        if steps == 0
            || !self.shell_config.shell.show_brightness
            || !self
                .output_router
                .outputs()
                .any(|route| route.name() == output)
            || !self
                .display_brightness
                .get(output)
                .is_some_and(Result::is_ok)
        {
            return;
        }
        if let Some(worker) = &self.backlight_worker {
            let _ = worker.cmd_tx.send(
                crate::services::backlight_worker::BacklightCommand::AdjustOutput {
                    output: output.to_owned(),
                    delta: steps.saturating_mul(10),
                },
            );
        }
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

    #[allow(dead_code)]
    pub fn tray_dock(&self) -> &crate::services::tray_dock_state::TrayDockState {
        &self.tray_dock
    }

    /// The desktop entries that the shell can launch.
    pub fn app_catalog(&self) -> &crate::services::app_launcher::AppCatalog {
        &self.app_catalog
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
        self.dock_apps = crate::services::dock::build_dock(
            &windows,
            &self.app_catalog,
            &self.shell_config.shell.dock_pins,
        );
    }

    fn toggle_dock_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let pinned = self
            .shell_config_runtime
            .desired()
            .shell
            .dock_pins
            .iter()
            .any(|pin| pin == id);
        self.set_dock_pin(id, !pinned, cx);
    }

    fn set_dock_pin(&mut self, id: &str, pinned: bool, cx: &mut Context<Self>) {
        let mut next = self.shell_config_runtime.desired().clone();
        let pins = &mut next.shell.dock_pins;
        if pinned {
            if self.app_catalog.get(id).is_none() || pins.iter().any(|pin| pin == id) {
                return;
            }
            pins.push(id.to_owned());
        } else {
            let Some(index) = pins.iter().position(|pin| pin == id) else {
                return;
            };
            pins.remove(index);
        }
        if let Err(error) = self.shell_config_runtime.apply(next) {
            self.osd.set(format!("Dock favorites: {error}"));
            cx.notify();
        }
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
        let focused = self.state().focused_window();
        let target = app
            .windows
            .iter()
            .find(|window| focused.is_some_and(|id| id.as_str() == window.address))
            .or_else(|| app.windows.first());
        if let Some(window) = target {
            self.request_window_action(WindowId::new(window.address.clone()), true);
            return;
        }
        if let Some(entry) = &app.desktop_entry {
            self.launch_desktop_entry(entry.clone(), false);
        }
    }

    fn toggle_night_light(&mut self, cx: &mut Context<Self>) {
        self.set_night_light(self.night_light.is_none(), cx);
    }

    fn sync_night_light_schedule(&mut self, cx: &mut Context<Self>) {
        use chrono::Timelike;
        let target = (self.shell_config.shell.night_light_schedule
            && self.availability.command_session().is_some())
        .then(|| crate::services::night_light::scheduled_at(chrono::Local::now().hour()));
        if target != self.night_light_schedule_target {
            self.night_light_schedule_target = target;
            if let Some(enabled) = target {
                self.set_night_light(enabled, cx);
            }
        }
    }

    fn set_night_light(&mut self, enabled: bool, cx: &mut Context<Self>) {
        use crate::services::night_light::{NightLight, Status};

        if enabled && self.night_light.is_some() {
            return;
        }
        self.night_light_generation = self.night_light_generation.wrapping_add(1);
        let generation = self.night_light_generation;
        self.night_light_status = None;
        if !enabled {
            self.night_light = None;
            cx.notify();
            return;
        }
        match NightLight::start() {
            Ok((worker, updates)) => {
                self.night_light = Some(worker);
                self.night_light_status = Some(Status::Starting);
                cx.spawn(async move |shell, cx| {
                    while let Ok(status) = updates.recv().await {
                        let active = shell.update(cx, |shell, cx| {
                            if shell.night_light_generation != generation {
                                return false;
                            }
                            shell.night_light_status = Some(status);
                            cx.notify();
                            true
                        });
                        if !matches!(active, Ok(true)) {
                            return;
                        }
                    }
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.night_light_generation == generation {
                            shell.night_light = None;
                            if !matches!(shell.night_light_status, Some(Status::Unavailable(_))) {
                                shell.night_light_status = Some(Status::Unavailable(
                                    "Compositor connection closed".into(),
                                ));
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Err(error) => self.night_light_status = Some(Status::Unavailable(error.to_string())),
        }
        cx.notify();
    }

    fn toggle_keep_awake(&mut self, cx: &mut Context<Self>) {
        if self.keep_awake.take().is_some() {
            cx.notify();
            return;
        }
        if self.keep_awake_pending {
            return;
        }
        self.keep_awake_pending = true;
        let result = cx
            .background_executor()
            .spawn(async { crate::services::keep_awake::acquire() });
        cx.spawn(async move |shell, cx| {
            let result = result.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.keep_awake_pending = false;
                match result {
                    Ok(inhibitor) => shell.keep_awake = Some(inhibitor),
                    Err(error) => {
                        shell
                            .failure_history
                            .record("Keep Awake", error.to_string());
                        shell.osd.set(format!("Keep Awake failed: {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Start one desktop entry through the launcher worker.
    fn launch_desktop_entry(&mut self, id: String, from_picker: bool) {
        if from_picker && self.pending_picker_launch.is_some() {
            return;
        }
        self.next_launch_id = self.next_launch_id.wrapping_add(1);
        let request = self.next_launch_id;
        let result = self
            .launcher_worker
            .as_ref()
            .ok_or_else(|| "the launcher worker is not running".to_owned())
            .and_then(|worker| {
                worker
                    .cmd_tx
                    .send(crate::services::app_launcher::LauncherCommand::Launch {
                        id,
                        args: Vec::new(),
                        request,
                    })
                    .map_err(|error| error.to_string())
            });
        match result {
            Ok(()) if from_picker => self.pending_picker_launch = Some(request),
            Ok(()) => {}
            Err(error) => self.failure_history.record("Launch application", error),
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
        mut config: crate::services::shell_config::ShellConfig,
    ) -> Result<u64, String> {
        config
            .shell
            .dock_pins
            .clone_from(&self.shell_config_runtime.desired().shell.dock_pins);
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
                self.refresh_dock();
                if let Some(launcher) = &self.launcher_entity {
                    launcher.update(cx, |_, cx| cx.notify());
                }
                self.tokens.preferences = appearance.to_preferences();
                self.sync_wallpaper_accent();
                self.sync_night_light_schedule(cx);
                if !config.shell.show_weather {
                    self.weather = None;
                }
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
                        if panel.pending {
                            panel.pending = false;
                            panel.status = Some("Applied".to_owned());
                        }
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

    /// Whether the launcher is open or waiting for its surface.
    pub(crate) fn launcher_visible(&self) -> bool {
        self.launcher_window.is_some() || self.launcher_window_request.is_some()
    }

    /// Toggle the application launcher window.
    pub(crate) fn toggle_launcher(
        &mut self,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        self.toggle_launcher_with_reply(cx, None, anchor);
    }

    fn toggle_launcher_with_reply(
        &mut self,
        cx: &mut Context<Self>,
        reply: Option<std::sync::mpsc::Sender<String>>,
        anchor: Option<emerge::OverlayAnchor>,
    ) {
        if self.launcher_visible() {
            if let Some(reply) = reply {
                self.close_launcher(cx);
                let _ = reply.send("closed".to_owned());
            } else if anchor.is_some() {
                self.retract_launcher(true, cx);
            } else {
                self.close_launcher(cx);
            }
        } else {
            self.show_launcher(cx, reply, anchor);
        }
    }

    /// Show the application launcher window.
    fn show_launcher(
        &mut self,
        cx: &mut Context<Self>,
        reply: Option<std::sync::mpsc::Sender<String>>,
        anchor: Option<emerge::OverlayAnchor>,
    ) {
        if self.availability.command_session().is_some() {
            if self.overview_visible() || self.overview_window_request.is_some() {
                self.hide_overview(cx);
            }
            self.close_clipboard_history(cx);
        }
        self.close_system_menu(cx);
        self.close_launcher(cx);
        let request = DeferredWindowRequest::new();
        self.launcher_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(240.), px(160.)),
                size(px(520.), px(440.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("Apps".into()),
                ..Default::default()
            }),
            focus: true,
            ..Default::default()
        };
        let display_id = self.focused_display_id(cx);
        let motion = if let Some(anchor) = anchor {
            self.overlay_motion(
                &mut options,
                "rshell-launcher",
                display_id,
                false,
                Some(anchor),
            )
        } else if self.availability.command_session().is_some()
            && let Some(display) = cx
                .displays()
                .into_iter()
                .find(|display| Some(display.id()) == display_id)
        {
            self.configure_frost_overlay(&mut options, "rshell-launcher", display_id, false);
            emerge::Emerge::centered(
                &mut options,
                &*display,
                self.logical_display_size(&*display),
            )
        } else {
            emerge::Emerge::settled()
        };
        let captured: Rc<RefCell<Option<Entity<LauncherView>>>> = Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        let captured_for_result = captured.clone();
        let tokens_snapshot = self.tokens().clone();
        let failure_reply = reply.clone();
        defer_window_open(
            cx,
            request,
            "launcher",
            options,
            move |window, cx| {
                let entity = cx.new(|cx| {
                    LauncherView::new(
                        shell_entity.clone(),
                        window,
                        cx,
                        tokens_snapshot.clone(),
                        motion,
                    )
                });
                *captured_for_open.borrow_mut() = Some(entity.clone());
                entity
            },
            move |shell, handle| {
                shell.launcher_window = Some(handle);
                shell.launcher_entity = captured_for_result.borrow().clone();
                shell.launcher_window_request = None;
                if let Some(reply) = reply {
                    let _ = reply.send("opened".to_owned());
                }
            },
            move |shell| {
                shell.launcher_window_request = None;
                shell.osd.set("Failed to open the launcher");
                if let Some(reply) = failure_reply {
                    let _ = reply.send("error: failed to open launcher".to_owned());
                }
            },
        );
    }

    fn retract_launcher(&mut self, toggle: bool, cx: &mut Context<Self>) {
        let reduced = self.tokens.preferences.reduced_motion;
        let retracting = self
            .launcher_window
            .and_then(|window| window.downcast::<LauncherView>())
            .and_then(|window| {
                window
                    .update(cx, |view, _, cx| {
                        if !view.motion.anchored() {
                            return false;
                        }
                        if toggle {
                            view.motion.toggle_retraction(reduced);
                        } else {
                            view.motion.retract(reduced);
                        }
                        cx.notify();
                        true
                    })
                    .ok()
            })
            .unwrap_or(false);
        if !retracting {
            self.close_launcher(cx);
        }
    }

    /// Close the application launcher window.
    fn close_launcher(&mut self, cx: &mut Context<Self>) {
        self.pending_picker_launch = None;
        if let Some(request) = self.launcher_window_request.take() {
            request.cancel();
        }
        if let Some(window) = self.launcher_window.take() {
            self.remove_popup(window, cx);
            cx.notify();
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
        self.close_system_menu(cx);
        self.close_diagnostics(cx);
        if self.availability.command_session().is_some() {
            self.close_settings(cx);
        }
        let request = DeferredWindowRequest::new();
        self.diagnostics_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let mut options = WindowOptions {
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
        let display = self
            .bar_target
            .as_ref()
            .map(|target| target.display_id)
            .or_else(|| self.focused_display_id(cx));
        let motion = self.overlay_motion(&mut options, "rshell-diagnostics", display, false, None);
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
                    DiagnosticsView::new(
                        shell_entity.clone(),
                        window,
                        cx,
                        tokens_snapshot.clone(),
                        motion,
                    )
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
            self.remove_popup(window, cx);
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
        self.close_system_menu(cx);
        self.close_settings(cx);
        if self.availability.command_session().is_some() {
            self.close_diagnostics(cx);
        }
        let request = DeferredWindowRequest::new();
        self.settings_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let mut options = WindowOptions {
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
        let display = self
            .bar_target
            .as_ref()
            .map(|target| target.display_id)
            .or_else(|| self.focused_display_id(cx));
        let motion = self.overlay_motion(&mut options, "rshell-settings", display, false, None);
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
                        motion,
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

    fn sync_wallpaper_accent(&mut self) {
        let accent = self
            .background_image
            .as_ref()
            .and_then(|image| image.accent)
            .filter(|_| self.shell_config.appearance.wallpaper_accent);
        self.tokens.set_wallpaper_accent(accent);
        if let Some(session) = self.availability.command_session()
            && (accent.is_some() || self.wallpaper_border_queued)
        {
            match self.session.set_wallpaper_border(session, accent) {
                Ok(()) => self.wallpaper_border_queued = true,
                Err(error) => self
                    .failure_history
                    .record("Apply wallpaper border", error.to_string()),
            };
        }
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

    /// Dispatch one local command request and send its bounded reply.
    fn dispatch_command_request(
        &mut self,
        command: &str,
        reply_tx: std::sync::mpsc::Sender<String>,
        cx: &mut Context<Self>,
    ) {
        if command == "launcher" {
            self.toggle_launcher_with_reply(cx, Some(reply_tx), None);
            return;
        }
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
                    self.popup_backdrops.remove(&window);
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

    /// Close the overview panel window and drop its entity handle.
    fn close_overview_panel(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.overview_window_request.take() {
            request.cancel();
        }
        if let Some(window) = self.overview_panel.take() {
            self.remove_popup(window, cx);
        }
        if let Some(panel) = self.overview_panel_entity.take() {
            panel.update(cx, |panel, cx| {
                if let Some(image) = panel.frame.take() {
                    cx.drop_image(image, None);
                }
            });
        }
    }

    /// Open the overview panel surface on the focused output.
    ///
    fn open_overview_panel(
        &mut self,
        cx: &mut Context<Self>,
        anchor: Option<emerge::OverlayAnchor>,
    ) {
        if self.availability.command_session().is_some() {
            self.close_launcher(cx);
            self.close_clipboard_history(cx);
        }
        self.close_system_menu(cx);
        let request = DeferredWindowRequest::new();
        self.overview_window_request = Some(request.clone());
        let shell_entity = cx.entity();
        let display_id = self.focused_display_id(cx);
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(100.), px(100.)),
                size(px(640.), px(360.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("Overview".into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            display_id,
            app_id: Some("rshell-overview".to_owned()),
            ..Default::default()
        };

        let motion =
            self.overlay_motion(&mut options, "rshell-overview", display_id, false, anchor);

        let preview = self.state().focused_window().cloned();
        let preview_status = match preview.as_ref() {
            Some(id) => self
                .start_overview_capture(id, cx)
                .err()
                .unwrap_or_else(|| "Loading window preview".into()),
            None => "No focused window".into(),
        };
        let captured = Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        defer_window_open(
            cx,
            request,
            "overview",
            options,
            move |window, cx| {
                let entity = cx.new(|cx| {
                    let focus_handle = cx.focus_handle();
                    focus_handle.focus(window, cx);
                    OverviewPanel {
                        shell: shell_entity.clone(),
                        focus_handle,
                        frame: None,
                        motion,
                        preview: preview.clone(),
                        preview_status,
                        _subscription: cx.observe(&shell_entity, |_, _, cx| cx.notify()),
                    }
                });
                *captured_for_open.borrow_mut() = Some(entity.clone());
                entity
            },
            move |shell, handle| {
                shell.overview_panel = Some(handle);
                shell.overview_panel_entity = captured.borrow().clone();
                shell.overview_window_request = None;
                shell.overview.show_confirmed();
            },
            |shell| {
                shell.overview_window_request = None;
                shell.stop_capture();
                shell.osd.set("Failed to open Overview");
            },
        );
    }

    fn start_overview_capture(
        &mut self,
        id: &WindowId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let address = id
            .as_str()
            .strip_prefix("0x")
            .and_then(|hex| u64::from_str_radix(hex, 16).ok())
            .filter(|address| *address != 0)
            .ok_or_else(|| "No compositor address for the focused window".to_owned())?;
        let instance = self.capture_instance;
        let (controller, frames, statuses) = CaptureController::start(CaptureOptions {
            target_address: Some(address),
            ..Default::default()
        })?;
        self.capture_controller = Some(controller);
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let terminal = statuses.try_iter().find_map(|status| match status {
                    CaptureStatus::Error(reason) | CaptureStatus::Unavailable { reason } => {
                        Some(reason)
                    }
                    CaptureStatus::SourceClosed => Some("The window closed".into()),
                    _ => None,
                });
                let frame = frames
                    .try_iter()
                    .last()
                    .and_then(|frame| frame_to_render_image(&frame).ok());
                let result = weak.update(cx, |shell, cx| {
                    if shell.capture_instance != instance {
                        return false;
                    }
                    if let Some(panel) = shell.overview_panel_entity.clone() {
                        panel.update(cx, |panel, cx| {
                            if terminal.is_some() || frame.is_some() {
                                if let Some(previous) = panel.frame.take() {
                                    cx.drop_image(previous, None);
                                }
                                if let Some(reason) = &terminal {
                                    panel.preview_status.clone_from(reason);
                                } else {
                                    panel.frame = frame;
                                }
                                cx.notify();
                            }
                        });
                    }
                    if terminal.is_some() {
                        shell.stop_capture();
                        return false;
                    }
                    true
                });
                if !matches!(result, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        Ok(())
    }

    /// Stop the capture worker and release its resources without blocking the
    /// UI thread. A running worker can block inside Wayland registry setup, so
    /// we only signal stop and drop the join handle; the detached worker checks
    /// the stop flag after startup and releases its capture.
    fn stop_capture(&mut self) {
        self.capture_controller = None;
        self.capture_instance = self.capture_instance.saturating_add(1);
    }

    /// Hide the overview, stop the capture stream, close the panel, and return
    /// focus.
    fn hide_overview(&mut self, cx: &mut Context<Self>) {
        self.stop_capture();
        self.close_overview_panel(cx);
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

    /// Cycle the main compositor keyboard and wait for readback.
    pub fn next_keyboard_layout(&mut self) {
        if self.keyboard_switch_pending {
            return;
        }
        let Some(session) = self.availability.command_session() else {
            self.osd
                .set("Keyboard layout requires a Hyprland connection");
            return;
        };
        match self.session.switch_keyboard_layout(session) {
            Ok(()) => self.keyboard_switch_pending = true,
            Err(error) => self.osd.set(format!("Keyboard layout: {error}")),
        }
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
                self.sync_wallpaper_accent();
                self.sync_night_light_schedule(cx);
                self.refresh_dock();
                self.sync_bar_output(cx);
                self.reconcile_background_surfaces(cx);
                cx.notify();
            }
            SessionUpdate::Event { session, event } => {
                if !self.availability.is_runtime_session(session) {
                    return;
                }

                match &event {
                    crate::services::hyprland::Event::WorkspaceDragStarted { address } => {
                        self.show_workspace_drag(session, address.clone(), cx);
                        return;
                    }
                    crate::services::hyprland::Event::WorkspaceDragEnded { position } => {
                        self.finish_workspace_drag(session, *position, cx);
                        return;
                    }
                    crate::services::hyprland::Event::ConfigReloaded
                    | crate::services::hyprland::Event::MonitorRemoved { .. } => {
                        self.close_workspace_drag(cx);
                    }
                    _ => {}
                }

                let monitor_change = match &event {
                    crate::services::hyprland::Event::FocusedMonitor { monitor, .. } => {
                        self.output_router.set_focused(monitor);
                        false
                    }
                    crate::services::hyprland::Event::MonitorAdded { name } => {
                        self.output_router.add_monitor(name);
                        true
                    }
                    crate::services::hyprland::Event::MonitorRemoved { name } => {
                        self.output_router.remove_monitor(name);
                        true
                    }
                    crate::services::hyprland::Event::ConfigReloaded => {
                        self.sync_wallpaper_accent();
                        true
                    }
                    crate::services::hyprland::Event::ActiveLayout { keyboard, layout } => {
                        if self.keyboard_name.is_none()
                            || self.keyboard_name.as_deref() == Some(keyboard.as_str())
                        {
                            if self.keyboard_name.is_none() {
                                self.keyboard_name = Some(keyboard.clone());
                            }
                            self.keyboard_layout = Some(layout.clone());
                        }
                        false
                    }
                    _ => false,
                };

                let previous_workspace = self.state().active_workspace();
                apply_event(self.coordinator.state_mut(), &event);
                if matches!(
                    event,
                    crate::services::hyprland::Event::WorkspaceActivated { .. }
                        | crate::services::hyprland::Event::FocusedMonitor { .. }
                ) && let Some(workspace) = self.state().active_workspace()
                    && Some(workspace) != previous_workspace
                {
                    let _ = self.session.refresh_workspace_focus(session, workspace);
                }
                self.refresh_dock();
                if monitor_change {
                    if self.system_menu_window.is_some() {
                        self.refresh_display_brightness();
                    }
                    self.request_monitor_refresh();
                    self.sync_bar_output(cx);
                    self.reconcile_background_surfaces(cx);
                }
                cx.notify();
            }
            SessionUpdate::WorkspaceDragLayout {
                session,
                drag,
                rectangles,
            } => {
                if self.availability.is_runtime_session(session)
                    && self.workspace_drag.accepts(drag)
                {
                    self.update_drag_rectangles(rectangles, cx);
                    cx.notify();
                }
            }
            SessionUpdate::WorkspaceDropFailed { session, reason } => {
                if self.availability.is_runtime_session(session) {
                    self.osd.set(format!("Could not move window: {reason}"));
                    cx.notify();
                }
            }
            SessionUpdate::WorkspaceFocus {
                session,
                workspace,
                address,
            } => {
                if self.availability.is_runtime_session(session)
                    && self.state().active_workspace() == Some(workspace)
                    && !self
                        .state()
                        .focused_window()
                        .and_then(|id| self.state().window(id))
                        .is_some_and(|window| window.workspace() == Some(workspace))
                    && let Some(id) = address.map(WindowId::new)
                    && self
                        .state()
                        .window(&id)
                        .is_some_and(|window| window.workspace() == Some(workspace))
                {
                    self.coordinator.state_mut().set_focused_window(Some(id));
                    cx.notify();
                }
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
                self.hide_overview(cx);
                self.close_workspace_drag(cx);
                self.close_settings(cx);
                self.close_diagnostics(cx);
                self.keyboard_layout = None;
                self.keyboard_name = None;
                self.keyboard_switch_pending = false;
                self.display_brightness.clear();
                self.night_light_schedule_target = None;
                self.set_night_light(false, cx);
                self.close_launcher(cx);
                self.close_clipboard_history(cx);
                self.close_notification_toast(cx);
                self.close_system_menu(cx);
                // The running windows are no longer confirmed, so the dock
                // shows nothing until a new snapshot lands.
                self.dock_apps.clear();
                self.close_dock(cx);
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
                cx.notify();
            }
            SessionUpdate::KeyboardLayoutChanged { session, result } => {
                if self.availability.command_session() != Some(session) {
                    return;
                }
                self.keyboard_switch_pending = false;
                match result {
                    Ok(layout) => {
                        self.osd.set(format!("Keyboard layout · {}", layout.layout));
                        self.keyboard_name = Some(layout.name);
                        self.keyboard_layout = Some(layout.layout);
                    }
                    Err(error) => self.osd.set(error),
                }
                cx.notify();
            }
            SessionUpdate::WallpaperBorderFailed { session, reason } => {
                if self.availability.is_live(session) {
                    self.failure_history
                        .record("Apply wallpaper border", reason);
                    cx.notify();
                }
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
        self.close_bar_tooltip(cx);
        self.close_notification_toast(cx);
        self.close_system_menu(cx);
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
        let available_outputs: std::collections::BTreeMap<String, WallpaperOutput> = self
            .output_router
            .outputs()
            .filter_map(|route| {
                let display = display_for_output(&displays, route.name())?;
                let width = route.logical_width()?;
                let height = route.logical_height()?;
                Some((
                    route.name().to_owned(),
                    WallpaperOutput {
                        display_id: display.id(),
                        bounds: Bounds::new(
                            display.bounds().origin,
                            size(px(width.round()), px(height.round())),
                        ),
                    },
                ))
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

        // Recreate a surface only if its output or logical geometry changed.
        let removed: Vec<String> = self
            .background_surfaces
            .iter()
            .filter(|(name, (_, _, target))| available_outputs.get(*name) != Some(target))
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
        for (output_name, target) in &available_outputs {
            if self.background_surfaces.contains_key(output_name) {
                continue;
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(target.bounds)),
                focus: false,
                show: true,
                kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                    namespace: "rshell.wallpaper".to_owned(),
                    layer: layer_shell::Layer::Background,
                    anchor: layer_shell::Anchor::TOP
                        | layer_shell::Anchor::BOTTOM
                        | layer_shell::Anchor::LEFT
                        | layer_shell::Anchor::RIGHT,
                    exclusive_zone: Some(px(-1.0)),
                    exclusive_edge: None,
                    margin: Some((px(0.), px(0.), px(0.), px(0.))),
                    keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                }),
                display_id: Some(target.display_id),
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
                        .insert(output_name.clone(), (handle.into(), entity, *target));
                }
                Err(error) => {
                    eprintln!("rshell: failed to open background surface: {error:#}");
                }
            }
        }
    }

    fn close_background_surfaces(&mut self, cx: &mut Context<Self>) {
        let surfaces = std::mem::take(&mut self.background_surfaces);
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

        if let Some(route) = self.output_router.select(
            self.preferred_output.as_deref(),
            self.bar_target
                .as_ref()
                .and_then(|target| target.monitor_name.as_deref()),
            &available,
        ) && let Some(display) = display_for_output(displays, route.name())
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

    /// Get the compositor size for positions in layer-shell coordinates.
    fn logical_display_size(
        &self,
        display: &dyn PlatformDisplay,
    ) -> gpui_kit::Size<gpui_kit::Pixels> {
        // Wayland's integer buffer scale is not the compositor's output scale.
        let uuid = display.uuid().ok();
        let route = self.output_router.outputs().find(|route| {
            uuid == Some(Uuid::new_v5(&Uuid::NAMESPACE_DNS, route.name().as_bytes()))
        });
        let fallback = display.bounds().size;
        size(
            route
                .and_then(|route| route.logical_width())
                .map_or(fallback.width, px),
            route
                .and_then(|route| route.logical_height())
                .map_or(fallback.height, px),
        )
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
                    .filter(|(_, (_, _, target))| target.display_id == display_id)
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
/// A workspace navigator with an optional preview of the previously focused window.
pub struct OverviewPanel {
    shell: Entity<ShellApp>,
    focus_handle: FocusHandle,
    frame: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    motion: emerge::Emerge,
    preview: Option<WindowId>,
    preview_status: String,
    _subscription: Subscription,
}

impl emerge::EmergeView for OverviewPanel {
    fn motion(&mut self) -> &mut emerge::Emerge {
        &mut self.motion
    }
}

impl OverviewPanel {
    fn content(&self, tokens: &Tokens, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (tint, ink, secondary) = materials::frost_palette(tokens);
        let shell = self.shell.read(cx);
        let state = shell.state();
        let mut list = div()
            .id("overview-workspaces")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .pr_2();
        for workspace in state.workspaces() {
            let id = workspace.id();
            let label = workspace
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| workspace.number().to_string());
            let active = state.active_workspace() == Some(id);
            let handle = self.shell.clone();
            let mut group = div().flex().flex_col().gap_1().child(
                materials::control(
                    ("overview-workspace", id.value()),
                    tokens,
                    if active {
                        ControlState::Focused
                    } else {
                        ControlState::Resting
                    },
                )
                .w_full()
                .child(format!("Workspace {label}"))
                .on_click(move |_, window, cx| {
                    let popup = window.window_handle();
                    let handle = handle.clone();
                    cx.defer(move |cx| {
                        handle.update(cx, |shell, cx| {
                            if shell.request_workspace(id) {
                                shell.retract_popup(popup, cx);
                            }
                        });
                    });
                }),
            );
            for window in state
                .windows()
                .filter(|window| window.workspace() == Some(id))
            {
                let id = window.id().clone();
                let handle = self.shell.clone();
                let app_name = window
                    .app_id()
                    .map(|class| shell.app_catalog().display_name_for_class(class));
                let title = if window.title().is_empty() {
                    app_name.as_deref().unwrap_or("Untitled window").to_owned()
                } else {
                    window.title().to_owned()
                };
                group = group.child(
                    materials::control(
                        format!("overview-window-{}", id.as_str()),
                        tokens,
                        ControlState::Resting,
                    )
                    .w_full()
                    .text_sm()
                    .child(div().min_w(px(0.)).truncate().child(title))
                    .on_click(move |_, window, cx| {
                        let popup = window.window_handle();
                        let handle = handle.clone();
                        let id = id.clone();
                        cx.defer(move |cx| {
                            handle.update(cx, |shell, cx| {
                                if shell.request_window(id) {
                                    shell.retract_popup(popup, cx);
                                }
                            });
                        });
                    }),
                );
            }
            list = list.child(group);
        }
        if state.workspace_count() == 0 {
            list = list.child(div().text_color(secondary).child("No workspaces available"));
        }
        let preview_title = self
            .preview
            .as_ref()
            .and_then(|id| state.window(id))
            .map(|window| window.title().to_owned())
            .unwrap_or_else(|| "Window preview".into());
        let handle = self.shell.clone();
        let preview_id = self.preview.clone();
        let preview = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .truncate()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(preview_title),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_some(self.frame.clone(), |pane, frame| {
                        pane.child(
                            img(gpui_kit::ImageSource::Render(frame))
                                .size_full()
                                .object_fit(gpui_kit::ObjectFit::Contain),
                        )
                    })
                    .when(self.frame.is_none(), |pane| {
                        pane.child(
                            div()
                                .text_sm()
                                .text_color(secondary)
                                .child(self.preview_status.clone()),
                        )
                    }),
            );
        div()
            .size_full()
            .bg(tint)
            .rounded(px(materials::radius(MaterialType::Frost, tokens)))
            .border_1()
            .border_color(materials::bar_edge(tokens))
            .text_color(ink)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .track_focus(&self.focus_handle)
            .on_key_down(move |event: &gpui_kit::KeyDownEvent, window, cx| {
                let popup = window.window_handle();
                let handle = handle.clone();
                match event.keystroke.key.as_str() {
                    "escape" => cx.defer(move |cx| {
                        handle.update(cx, |shell, cx| shell.retract_popup(popup, cx))
                    }),
                    "enter" => {
                        if let Some(id) = preview_id.clone() {
                            cx.defer(move |cx| {
                                handle.update(cx, |shell, cx| {
                                    if shell.request_window(id) {
                                        shell.retract_popup(popup, cx);
                                    }
                                })
                            });
                        }
                    }
                    _ => {}
                }
            })
            .child(
                div()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Overview"),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .gap_3()
                    .child(div().w(px(216.)).min_h(px(0.)).child(list))
                    .child(preview),
            )
    }
}

impl Render for OverviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.shell.read(cx).tokens().clone();
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let content = div()
            .size_full()
            .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
            .child(self.content(&tokens, cx));
        self.motion.panel(window, &tokens, content)
    }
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
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let surface = div()
            .w(viewport.width)
            .h(viewport.height)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();
        let (Some(image), Some((width, height))) = (&self.render_image, self.image_size) else {
            return surface;
        };
        let fitted = wallpaper_size(
            self.fit,
            viewport,
            size(px(width as f32), px(height as f32)),
        );
        surface.child(
            img(gpui_kit::ImageSource::Render(image.clone()))
                .w(fitted.width)
                .h(fitted.height)
                .flex_none()
                .object_fit(gpui_kit::ObjectFit::Fill),
        )
    }
}

fn wallpaper_size(
    fit: crate::services::wallpaper::WallpaperFit,
    viewport: gpui_kit::Size<gpui_kit::Pixels>,
    image: gpui_kit::Size<gpui_kit::Pixels>,
) -> gpui_kit::Size<gpui_kit::Pixels> {
    use crate::services::wallpaper::WallpaperFit;
    let horizontal = viewport.width / image.width;
    let vertical = viewport.height / image.height;
    match fit {
        WallpaperFit::Fill => viewport,
        WallpaperFit::Fit => image.map(|dimension| dimension * horizontal.min(vertical)),
        WallpaperFit::Cover => image.map(|dimension| dimension * horizontal.max(vertical)),
        WallpaperFit::Center => image,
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
pub fn open_shell(
    cx: &mut App,
    commands: async_channel::Receiver<crate::services::command_server::DispatchRequest>,
) {
    // The bar surface opens when the compositor reports its outputs. The
    // entity owns that decision, because the snapshot carries the output
    // scale that the layer surface needs.
    let shell = cx.new(ShellApp::new);
    cx.spawn(async move |cx| {
        while let Ok((command, reply)) = commands.recv().await {
            shell.update(cx, |shell, cx| {
                shell.dispatch_command_request(&command, reply, cx);
            });
        }
    })
    .detach();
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
    motion: emerge::Emerge,
    /// Keeps the keyboard interception alive while the window is open.
    _key_subscription: Subscription,
}

impl DiagnosticsView {
    fn new(
        shell: Entity<ShellApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
        tokens: crate::theme::Tokens,
        motion: emerge::Emerge,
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
                .update(cx, |view, cx| {
                    view.request_close(window.window_handle(), cx)
                })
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
            motion,
            _key_subscription: key_subscription,
        }
    }

    fn request_close(&self, popup: AnyWindowHandle, cx: &mut Context<Self>) -> bool {
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            shell.update(cx, |shell, cx| shell.retract_popup(popup, cx));
        });
        true
    }
}

impl Focusable for DiagnosticsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl emerge::EmergeView for DiagnosticsView {
    fn motion(&mut self) -> &mut emerge::Emerge {
        &mut self.motion
    }
}

impl Render for DiagnosticsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.tokens.clone();
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let (ink, secondary) = (
            materials::to_rgba(tokens.paper.text),
            materials::to_rgba(tokens.ink_secondary),
        );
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

        let content = div()
            .size_full()
            .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
            .bg(materials::to_rgba(tokens.paper.background))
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
            );
        self.motion.panel(window, &tokens, content)
    }
}

/// Clipboard history window.
///
/// The view keeps its selection in memory and uses the platform clipboard for
/// the copy action. Up and Down select entries, Enter copies the selected
/// entry, Delete clears the history, and Escape closes the window.
pub struct ClipboardHistoryView {
    shell: Entity<ShellApp>,
    motion: emerge::Emerge,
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
        motion: emerge::Emerge,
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
            motion,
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
            shell.update(cx, |shell, cx| shell.retract_clipboard_history(cx));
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

impl emerge::EmergeView for ClipboardHistoryView {
    fn motion(&mut self) -> &mut emerge::Emerge {
        &mut self.motion
    }
}

impl Render for ClipboardHistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.tokens.clone();
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let (tint, ink, secondary) = materials::frost_palette(&tokens);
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
        let clear_button =
            materials::control("clear-clipboard-history", &tokens, ControlState::Resting)
                .on_click(on_clear)
                .child("Clear history");

        let content = div()
            .size_full()
            .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
            .bg(tint)
            .rounded(px(materials::radius(MaterialType::Frost, &tokens)))
            .border_1()
            .border_color(materials::bar_edge(&tokens))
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
            );
        self.motion.panel(window, &tokens, content)
    }
}

/// Simple notifications history view.
/// Application launcher window.
///
/// The launcher lists the XDG desktop entries that the shell can launch. The
/// search field filters the list. Arrow keys move the selection, Enter starts
/// the selected entry, and Escape closes the window.
pub struct LauncherView {
    shell: Entity<ShellApp>,
    tokens: crate::theme::Tokens,
    motion: emerge::Emerge,
    search: Entity<gpui_kit::component::input::InputState>,
    query: String,
    selected_id: Option<String>,
    scroll: gpui_kit::UniformListScrollHandle,
    /// Intercepts launcher keys before the text input consumes them.
    _key_subscription: Subscription,
}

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

impl LauncherView {
    fn new(
        shell: Entity<ShellApp>,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
        tokens: crate::theme::Tokens,
        motion: emerge::Emerge,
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
                view.selected_id = None;
                view.scroll.scroll_to_item(0, gpui_kit::ScrollStrategy::Top);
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
            motion,
            search,
            query: String::new(),
            selected_id: None,
            scroll: gpui_kit::UniformListScrollHandle::new(),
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

    fn selected_position(&self, items: &[LauncherItem]) -> usize {
        self.selected_id
            .as_ref()
            .and_then(|id| items.iter().position(|item| &item.id == id))
            .unwrap_or(0)
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let items = self.matching_items(cx);
        let selection = next_selection_index(self.selected_position(&items), items.len(), delta);
        if let Some(item) = items.get(selection) {
            self.selected_id = Some(item.id.clone());
            self.scroll
                .scroll_to_item(selection, gpui_kit::ScrollStrategy::Nearest);
        }
    }

    fn launch_selected(&mut self, cx: &mut Context<Self>) {
        let items = self.matching_items(cx);
        if let Some(item) = items.get(self.selected_position(&items)) {
            self.shell.update(cx, |shell, _cx| {
                shell.launch_desktop_entry(item.id.clone(), true);
            });
        }
    }

    fn request_close(&self, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            shell.update(cx, |shell, cx| shell.retract_launcher(false, cx));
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
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        let tokens = self.tokens.clone();
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let (tint, ink, secondary) = materials::frost_palette(&tokens);
        let search_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        let items = self.matching_items(cx);
        let total = items.len();

        let row_tokens = tokens.clone();
        let selection = self.selected_position(&items);
        let shell = self.shell.clone();
        let pins = self.shell.read(cx).shell_config.shell.dock_pins.clone();
        let list = gpui_kit::uniform_list("launcher-list", total, move |range, _, _| {
            range
                .map(|index| {
                    let item = &items[index];
                    let tokens = &row_tokens;
                    let selected = index == selection;
                    let state = if selected {
                        ControlState::Focused
                    } else {
                        ControlState::Resting
                    };
                    let (background, border, _) =
                        materials::resolve_style(state, MaterialType::Utility, tokens);
                    let resting = gpui_kit::rgba(0);
                    let (hover_background, _, _) = materials::resolve_style(
                        ControlState::Hovered,
                        MaterialType::Utility,
                        tokens,
                    );
                    let shell_entity = shell.clone();
                    let entry_id = item.id.clone();
                    let pin_id = item.id.clone();
                    let pin_shell = shell.clone();
                    let pinned = pins.contains(&item.id);
                    let on_launch =
                        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                            shell_entity.update(cx, |shell, _cx| {
                                shell.launch_desktop_entry(entry_id.clone(), true)
                            });
                        };

                    let icon: gpui_kit::AnyElement = if let Some(path) = item.icon_path.clone() {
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
                            .bg(materials::resolve_style(
                                ControlState::Resting,
                                MaterialType::Paper,
                                tokens,
                            )
                            .0)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(secondary)
                            .text_size(px(12.0))
                            .child(initial.to_string())
                            .into_any_element()
                    };

                    div()
                        .id(format!("launch-{}", item.id))
                        .w_full()
                        .px_2()
                        .min_h(px(36.))
                        .flex_shrink_0()
                        .rounded(px(materials::radius(MaterialType::Utility, tokens)))
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(if selected { background } else { resting })
                        .border_1()
                        .border_color(if selected || tokens.preferences.high_contrast {
                            border.unwrap_or(resting)
                        } else {
                            gpui_kit::rgba(0)
                        })
                        .text_color(ink)
                        .text_size(px(14.0))
                        .when(selected, |row| {
                            row.font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        })
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_background))
                        .on_click(on_launch)
                        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                            pin_shell.update(cx, |shell, cx| shell.toggle_dock_pin(&pin_id, cx));
                        })
                        .child(icon)
                        .child(
                            div()
                                .min_w(px(0.))
                                .flex_1()
                                .truncate()
                                .child(item.name.clone()),
                        )
                        .when(pinned, |row| {
                            row.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(secondary)
                                    .child("Pinned"),
                            )
                        })
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .w_full()
        .flex_1()
        .min_h(px(0.));

        let content = div()
            .size_full()
            .font_family(gpui_kit::component::Theme::global(cx).font_family.clone())
            .bg(tint)
            .rounded(px(materials::radius(MaterialType::Frost, &tokens)))
            .border_1()
            .border_color(materials::bar_edge(&tokens))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex_shrink_0()
                    .min_h(px(34.))
                    .rounded(px(10.))
                    .bg(materials::to_rgba(tokens.paper.background))
                    .text_color(materials::to_rgba(tokens.paper.text))
                    .shadow_sm()
                    .border_1()
                    .border_color(if search_focused {
                        materials::focus_color(&tokens)
                    } else {
                        materials::bar_edge(&tokens)
                    })
                    .child(
                        gpui_kit::component::input::Input::new(&self.search)
                            .appearance(false)
                            .prefix(
                                gpui_kit::svg()
                                    .path("icons/search.svg")
                                    .size(px(14.))
                                    .text_color(secondary),
                            )
                            .w_full(),
                    ),
            )
            .when(total == 0, |panel| {
                panel.child(
                    div()
                        .flex_1()
                        .text_color(secondary)
                        .text_size(px(12.))
                        .child("No matching application"),
                )
            })
            .when(total != 0, |panel| {
                let (fill, rim, _) =
                    materials::resolve_style(ControlState::Resting, MaterialType::Utility, &tokens);
                panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(rim.unwrap_or_else(|| materials::bar_edge(&tokens)))
                        .bg(fill)
                        .p_1()
                        .child(list),
                )
            })
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(11.0))
                    .child("Enter launch · Right-click pin · Escape close"),
            );
        self.motion.panel(window, &tokens, content)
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
