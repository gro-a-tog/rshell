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
use std::sync::PoisonError;
use std::time::Duration;

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, DisplayChanges, DisplayEvent, DisplayId, Entity,
    FocusHandle, Focusable, IntoElement, MouseButton, PlatformDisplay, Render, Role, Subscription,
    Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, div, img, layer_shell,
    prelude::*, px, size,
};
use log::{error, info, warn};
use uuid::Uuid;

use crate::application::Coordinator;
use crate::capture::{CaptureController, CaptureOptions, CaptureStatus, frame_to_render_image};
use crate::domain::{Action, ActionResult, SessionGeneration, ShellState, WindowId, WorkspaceId};
use crate::services::output_router::OutputRouter;
use crate::services::overview_state::OverviewConfirmedState;
use crate::services::session::{Session, SessionConfig, SessionUpdate};
use crate::services::state_sync::{
    ConnectionStatus, SessionAvailability, apply_event, apply_monitors, apply_snapshot,
};
use crate::theme::{ControlState, MaterialType, Tokens, controls, materials};
use crate::ui::osd::{Mishap, mishap};
use crate::ui::settings::SettingsPanel;
use crate::ui::shell::backdrop;
use crate::ui::{bar, dock, emerge, osd, system_menu, toast, tooltip, workspace_drag};

/// Namespace of the bar's layer-shell surface.
pub(in crate::ui) const BAR_NAMESPACE: &str = "rshell-bar";

/// The layer-shell namespace of the launcher.
pub(in crate::ui) const LAUNCHER_NAMESPACE: &str = "rshell-launcher";

/// The layer-shell namespace of the standalone clipboard history.
const CLIPBOARD_NAMESPACE: &str = "rshell-clipboard";

/// The layer-shell namespace of the overview.
const OVERVIEW_NAMESPACE: &str = "rshell-overview";

/// Environment variable that names the preferred Hyprland output.
const OUTPUT_ENV: &str = "RSHELL_OUTPUT";

/// How long the shell waits for the compositor before it opens the bar
/// without compositor information.
const BAR_OPEN_FALLBACK_MS: u64 = 750;

/// The output, display, and logical width that identify one bar surface.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::ui) struct BarTarget {
    pub(in crate::ui) monitor_name: Option<String>,
    pub(in crate::ui) display_id: DisplayId,
    pub(in crate::ui) logical_width: f32,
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
pub(in crate::ui) struct DeferredWindowRequest {
    active: Rc<Cell<bool>>,
}

impl Default for DeferredWindowRequest {
    fn default() -> Self {
        Self {
            active: Rc::new(Cell::new(true)),
        }
    }
}

impl DeferredWindowRequest {
    fn is_active(&self) -> bool {
        self.active.get()
    }

    pub(in crate::ui) fn cancel(&self) {
        self.active.set(false);
    }
}

/// Open a child window after the current shell update has ended.
///
/// GPUI draws the new root view before `open_window` returns. A child that
/// reads `ShellApp` during that first draw would otherwise read an entity
/// that is already mutably borrowed. The deferred callback runs at the app
/// level, so the shell entity is free while the child renders.
pub(in crate::ui) fn defer_window_open<V: Render + 'static>(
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
                error!("failed to open {label} window: {error:#}");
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
    pub(in crate::ui) tokens: Tokens,
    pub(in crate::ui) coordinator: Coordinator,
    pub(in crate::ui) session: Session,
    status: ConnectionStatus,
    pub(in crate::ui) availability: SessionAvailability,
    generation: SessionGeneration,
    clock: chrono::DateTime<chrono::Local>,
    pub(in crate::ui) overview: OverviewConfirmedState,
    pub(in crate::ui) capture_controller: Option<CaptureController>,
    pub(in crate::ui) overview_panel: Option<AnyWindowHandle>,
    overview_panel_entity: Option<Entity<OverviewPanel>>,
    pub(in crate::ui) overview_window_request: Option<DeferredWindowRequest>,
    pub(in crate::ui) settings_entity: Option<Entity<SettingsPanel>>,
    pub(in crate::ui) popup_backdrops:
        HashMap<AnyWindowHandle, crate::services::popup_backdrop::PopupBackdrop>,

    /// The display the shell's own Wayland surfaces connect to. An offline
    /// shell has none, so a scenario test never reaches the display it runs in.
    pub(in crate::ui) display_socket: Option<crate::services::display_socket::DisplaySocket>,
    pub(in crate::ui) system_menu_window: Option<AnyWindowHandle>,
    pub(in crate::ui) system_menu_entry: Option<system_menu::MenuEntry>,
    pub(in crate::ui) system_menu_request: Option<DeferredWindowRequest>,
    pub(in crate::ui) system_scroll: system_menu::SystemScroll,

    /// The optional Wayland clipboard selection worker.
    clipboard_worker: Option<crate::services::clipboard_worker::ClipboardWorker>,

    /// Bounded clipboard entries kept only in memory.
    pub(in crate::ui) clipboard_history: crate::services::clipboard_history::ClipboardHistory,

    /// Current clipboard service status.
    clipboard_status: crate::services::clipboard_history::ClipboardStatus,

    /// Whether a worker clear is waiting for its ordered acknowledgement.
    clipboard_clear_pending: bool,

    /// The clipboard history window, when it is open.
    pub(in crate::ui) clipboard_window: Option<AnyWindowHandle>,
    pub(in crate::ui) clipboard_entity: Option<Entity<ClipboardHistoryView>>,

    /// The pending clipboard history window request, if any.
    pub(in crate::ui) clipboard_window_request: Option<DeferredWindowRequest>,
    pub(in crate::ui) wallpaper_runtime: crate::services::wallpaper_runtime::WallpaperRuntime,

    /// The latest user wallpaper request. Save results use its generation to
    /// avoid clearing the status of a newer request.
    wallpaper_user_apply_generation: Option<u64>,
    brightness_level: Option<u8>,
    pub(in crate::ui) display_brightness: std::collections::BTreeMap<
        String,
        crate::Result<crate::services::display_brightness::Reading>,
    >,
    keyboard_layout: Option<String>,
    keyboard_switch_pending: bool,
    device_state: crate::services::device_state::DeviceServiceState,
    pub(in crate::ui) network_status: crate::services::network::NetworkStatus,
    pub(in crate::ui) weather: Option<crate::services::weather::Reading>,
    pub(in crate::ui) sensors: crate::services::sensors::Sample,
    pub(in crate::ui) lock_keys: [bool; 2],
    pub(in crate::ui) keep_awake: Option<zbus::zvariant::OwnedFd>,
    pub(in crate::ui) keep_awake_pending: bool,
    pub(in crate::ui) volume_worker: Option<crate::services::volume_worker::VolumeWorker>,

    /// The OSD notice and the pill that shows it under the bar.
    pub(in crate::ui) osd: osd::Osd,
    backlight_worker: Option<crate::services::backlight_worker::BacklightWorker>,
    battery_worker: Option<crate::services::battery_worker::BatteryWorker>,
    media_worker: Option<crate::services::mpris_worker::MediaWorker>,
    pub(in crate::ui) tray_menu: Option<system_menu::TrayMenu>,
    pub(in crate::ui) tray_menu_request: u64,
    pub(in crate::ui) tray_images: std::collections::BTreeMap<
        crate::services::tray_dock_state::TrayItemIdentity,
        std::sync::Arc<gpui_kit::RenderImage>,
    >,
    pub(in crate::ui) tray_worker: Option<crate::services::tray_worker::TrayWorker>,

    /// Runtime status of the StatusNotifierWatcher registration.
    tray_status: crate::services::diagnostics::RuntimeStatus,
    pub(in crate::ui) tray_dock: crate::services::tray_dock_state::TrayDockState,

    /// The desktop entries that the shell can launch.
    pub(in crate::ui) app_catalog: crate::services::app_launcher::AppCatalog,

    /// Whether the launcher worker has published its desktop-entry catalog.
    launcher_catalog_loaded: bool,

    /// The serialized launcher worker. It owns the catalog and starts apps.
    pub(in crate::ui) launcher_worker: Option<crate::services::app_launcher::LauncherWorker>,
    next_launch_id: u64,
    pending_picker_launch: Option<u64>,

    /// The launcher window, when it is open.
    pub(in crate::ui) launcher_window: Option<AnyWindowHandle>,
    pub(in crate::ui) launcher_entity: Option<Entity<LauncherView>>,

    /// The pending launcher window request, if any.
    launcher_window_request: Option<DeferredWindowRequest>,

    /// The running applications, grouped for the dock.
    pub(in crate::ui) dock_apps: Vec<crate::services::dock::DockApp>,
    pub(in crate::ui) dock_window: Option<AnyWindowHandle>,
    pub(in crate::ui) dock_request: Option<DeferredWindowRequest>,
    pub(in crate::ui) dock_target: Option<(DisplayId, u32, dock::Surface, bool)>,
    pub(in crate::ui) dock_reveal: dock::EdgeReveal,

    /// The accepted shell configuration. It owns the appearance preferences and
    /// the bar layout choices.
    pub(in crate::ui) shell_config: crate::services::shell_config::ShellConfig,

    /// The runtime that persists configuration updates off the UI thread.
    shell_config_runtime: crate::services::shell_config::ShellConfigRuntime,
    keyboard_name: Option<String>,
    pub(in crate::ui) last_notification_revision: u64,
    pub(in crate::ui) last_notification_arrival: u64,
    pub(in crate::ui) notification_toast: Option<toast::Toast>,
    pub(in crate::ui) toast_window: Option<AnyWindowHandle>,
    pub(in crate::ui) toast_request: Option<DeferredWindowRequest>,
    notification_shutdown_tx: Option<std::sync::mpsc::Sender<()>>,
    notification_server_thread: Option<std::thread::JoinHandle<()>>,

    /// Runtime status of the notification service.
    notification_status:
        std::sync::Arc<std::sync::Mutex<crate::services::diagnostics::RuntimeStatus>>,

    /// The last volume service error.
    volume_error: Option<crate::Error>,

    /// Whether the battery service confirmed that no battery is available.
    battery_unavailable: bool,

    /// Bounded history of failed user actions.
    pub(in crate::ui) failure_history: crate::services::diagnostics::FailureHistory,
    pub(in crate::ui) notification_coordinator: std::sync::Arc<
        std::sync::Mutex<crate::services::notification_state::NotificationCoordinator>,
    >,

    /// Capture instance counter, incremented on every capture start or
    /// retarget. The poller captures this value at spawn time and rejects
    /// frames and statuses from replaced workers.
    capture_instance: u64,
    pub(in crate::ui) bar_window: Option<AnyWindowHandle>,

    /// The bar window that is cleared and input-transparent while the
    /// see-through workspace drag pane covers it.
    pub(in crate::ui) drag_hidden_bar: Option<AnyWindowHandle>,

    /// The one tooltip, of a control of the bar or the dock.
    pub(in crate::ui) tooltips: tooltip::Tooltips,
    pub(in crate::ui) workspace_drag: workspace_drag::WorkspaceDrag,
    pub(in crate::ui) drag_elasticity: u8,
    pub(in crate::ui) bar_target: Option<BarTarget>,

    /// Background wallpaper surfaces, keyed by output name.
    background_surfaces: std::collections::BTreeMap<
        String,
        (AnyWindowHandle, Entity<BackgroundSurface>, WallpaperOutput),
    >,

    /// The currently displayed wallpaper image.
    pub(in crate::ui) background_image:
        Option<crate::services::wallpaper_runtime::DecodedWallpaper>,

    /// What is behind each shell surface, for the contrast rule.
    pub(in crate::ui) backdrops: backdrop::Backdrops,
    wallpaper_border_queued: bool,
    bar_open_pending: bool,
    pub(in crate::ui) output_router: OutputRouter,
    monitor_refresh_in_flight: bool,
    monitor_refresh_needed: bool,
    preferred_output: Option<String>,

    /// Whether this state runs without compositor-backed runtime surfaces.
    pub(in crate::ui) offline_mode: bool,
    _display_subscription: Option<Subscription>,
}

struct StartupSettings {
    shell: crate::services::shell_config::ShellConfig,
    wallpaper: crate::services::wallpaper::WallpaperSettings,
    clock: chrono::DateTime<chrono::Local>,

    /// The token set with the `tokens.toml` overrides, or the built-in set
    /// when the file cannot be used.
    meniscus: crate::theme::Meniscus,

    /// Why `tokens.toml` cannot be used.
    manifest_error: Option<crate::theme::manifest::Error>,
}

impl StartupSettings {
    fn load() -> Self {
        let (meniscus, manifest_error) = match crate::theme::manifest::load() {
            Ok(meniscus) => (meniscus, None),
            Err(error) => (Default::default(), Some(error)),
        };
        Self {
            shell: crate::services::shell_config::load(),
            wallpaper: crate::services::wallpaper::load_settings(),
            clock: chrono::Local::now(),
            meniscus,
            manifest_error,
        }
    }
}

/// The background runtimes that the shell cannot run without.
///
/// They start before the shell entity, so a failure stops startup the way a
/// failed [`Session::start`] does.
pub(in crate::ui) struct StartupRuntimes {
    shell_config: crate::services::shell_config::ShellConfigRuntime,
    wallpaper: crate::services::wallpaper_runtime::WallpaperRuntime,
}

impl StartupRuntimes {
    /// Start the runtimes with the saved settings. Fails when the OS refuses a
    /// worker thread.
    fn start(settings: &StartupSettings) -> crate::Result<Self> {
        Ok(Self {
            shell_config: crate::services::shell_config::ShellConfigRuntime::new(
                settings.shell.clone(),
            )?,
            wallpaper: crate::services::wallpaper_runtime::WallpaperRuntime::new(
                settings.wallpaper.clone(),
            )?,
        })
    }

    /// Start the runtimes with default settings for an offline scenario. The
    /// shell configuration runtime saves to `config_path`. Fails when the OS
    /// refuses a worker thread.
    #[cfg(test)]
    pub(in crate::ui) fn start_for_test(
        config_path: impl Into<std::path::PathBuf>,
    ) -> crate::Result<Self> {
        Ok(Self {
            shell_config: crate::services::shell_config::ShellConfigRuntime::from_path(
                crate::services::shell_config::ShellConfig::default(),
                config_path,
            )?,
            wallpaper: crate::services::wallpaper_runtime::WallpaperRuntime::new(
                Default::default(),
            )?,
        })
    }
}

impl ShellApp {
    /// Build the application state on a started session and start the
    /// background runtime.
    fn new(
        cx: &mut Context<Self>,
        mut startup: StartupSettings,
        session: Session,
        runtimes: StartupRuntimes,
    ) -> Self {
        let manifest_error = startup.manifest_error.take();
        let shell_config = &startup.shell;
        let tokens = Tokens::new(startup.meniscus, shell_config.appearance.to_preferences());
        let updates = session.receiver();

        Self::observe_popup_closes(cx);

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
                    let Ok((generation, workspace)) = weak.update(cx, |shell, _| {
                        let workspace = shell.state().active_workspace().filter(|_| {
                            shell.shell_config.shell.show_dock
                                && shell.availability.command_session().is_some()
                        });
                        (shell.generation, workspace)
                    }) else {
                        break;
                    };
                    let enabled = if let Some(workspace) = workspace {
                        let path = mode_dir.join(workspace.value().to_string());
                        cx.background_executor()
                            .spawn(async move { path.is_file() })
                            .await
                    } else {
                        false
                    };
                    if weak
                        .update(cx, |shell, cx| {
                            if shell.generation == generation
                                && (workspace.is_none()
                                    || shell.state().active_workspace() == workspace)
                            {
                                shell.sync_dock(enabled, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }

        // Sample local time off-thread. Timezone lookup can touch the filesystem.
        let mut clock = startup.clock;
        cx.spawn(async move |weak, cx| {
            loop {
                clock = bar::sample_next_minute(clock, cx.background_executor()).await;
                if weak
                    .update(cx, |shell, cx| {
                        shell.clock = clock;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        // The shell state does not exist yet, so a failed start is recorded
        // once it does.
        let sensors_failure = match crate::services::sensors::watch() {
            Ok(sensor_updates) => {
                cx.spawn(async move |weak, cx| {
                    while let Ok(sample) = sensor_updates.recv().await {
                        if weak
                            .update(cx, |shell, cx| {
                                if shell.sensors != sample {
                                    shell.sensors = sample;
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
                None
            }
            Err(error) => Some(error),
        };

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
                                error!("notification worker panicked");
                            }
                        })
                        .await;
                }
            }
        })
        .detach();

        // Keep saves in order and keep service polling live during disk I/O.
        let (wallpaper_saves, save_requests) =
            async_channel::unbounded::<(u64, crate::services::wallpaper::WallpaperSettings)>();
        let (saved, save_results) = async_channel::unbounded();
        let mut save_worker = Some(cx.background_executor().spawn(async move {
            while let Ok((generation, settings)) = save_requests.recv().await {
                let result = crate::services::wallpaper::save_settings(&settings);
                let _ = saved.try_send((generation, result));
            }
        }));
        let save_shutdown = wallpaper_saves.clone();
        cx.on_app_quit(move |_, _| {
            save_shutdown.close();
            let worker = save_worker.take();
            async move {
                if let Some(worker) = worker {
                    worker.await;
                }
            }
        })
        .detach();

        cx.spawn(async move |weak, cx| {
            while let Ok((generation, result)) = save_results.recv().await {
                if weak
                    .update(cx, |shell, cx| {
                        if let Err(error) = &result {
                            shell
                                .failure_history
                                .record("Persist wallpaper settings", error);
                        }
                        if shell.wallpaper_user_apply_generation == Some(generation)
                            && let Some(entity) = &shell.settings_entity
                        {
                            let message = match result {
                                Ok(()) => "Applied wallpaper".to_owned(),
                                Err(error) => format!("Applied but persist failed: {error}"),
                            };
                            entity.update(cx, |panel, cx| {
                                panel.pending = false;
                                panel.status = Some(message);
                                cx.notify();
                            });
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |weak, cx| {
            // Startup: start notification D-Bus server on a private thread.
            let _ = weak.update(cx, |shell, _cx| {
                let coord = shell.notification_coordinator.clone();
                let status = shell.notification_status.clone();
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                let spawned = std::thread::Builder::new()
                    .name(crate::services::thread_name::NOTIFICATIONS.into())
                    .spawn(move || {
                        match crate::services::dbus_notification::NotificationServer::from_coordinator(
                            coord,
                        ) {
                            Ok(server) => {
                                let scheduled = server.run_scheduler(rx, |claim| {
                                    *status.lock().unwrap_or_else(PoisonError::into_inner) =
                                        claim.into();
                                });
                                if let Err(error) = scheduled {
                                    error!("notification scheduler failed: {error}");
                                }
                            }
                            Err(e) => {
                                let e = crate::Error::from(e);
                                *status.lock().unwrap_or_else(PoisonError::into_inner) =
                                    crate::services::diagnostics::RuntimeStatus::Unavailable((&e).into());
                                error!("notification server failed: {e}");
                            }
                        }
                    });
                if let Some(handle) = shell.failure_history.record_start(
                    crate::services::diagnostics::Worker::Notifications,
                    spawned.map_err(crate::Error::from),
                ) {
                    shell.notification_shutdown_tx = Some(tx);
                    shell.notification_server_thread = Some(handle);
                }
            });

            // Startup: spawn tray worker.
            let _ = weak.update(cx, |shell, _cx| {
                let started = crate::services::tray_worker::TrayWorker::spawn();
                shell.tray_worker = shell
                    .failure_history
                    .record_start(crate::services::diagnostics::Worker::Tray, started);
            });

            // Startup: spawn the launcher worker. It discovers the desktop
            // entries on its own thread and publishes the catalog.
            let _ = weak.update(cx, |shell, _cx| {
                let started = crate::services::app_launcher::LauncherWorker::spawn();
                shell.launcher_worker = shell
                    .failure_history
                    .record_start(crate::services::diagnostics::Worker::Launcher, started);
            });

            // Startup: spawn the clipboard worker only when the user opted in.
            let _ = weak.update(cx, |shell, _cx| {
                if shell.shell_config.shell.clipboard_history {
                    shell.start_clipboard_worker();
                }
            });

            // The watcher is missing when it did not start or the shell is
            // closing.
            let started = crate::services::network::watch();
            let started = weak.update(cx, |shell, _cx| {
                shell
                    .failure_history
                    .record_start(crate::services::diagnostics::Worker::Network, started)
            });
            if let Ok(Some(network_updates)) = started {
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
            }

            // Startup: spawn media worker.
            let _ = weak.update(cx, |shell, _cx| {
                let started = crate::services::mpris_worker::MediaWorker::spawn();
                if let Some(worker) = shell
                    .failure_history
                    .record_start(crate::services::diagnostics::Worker::Media, started)
                {
                    let _ = worker
                        .cmd_tx
                        .send(crate::services::mpris_worker::MediaCommand::Refresh);
                    shell.media_worker = Some(worker);
                }
            });

            // Startup: spawn battery worker.
            let _ = weak.update(cx, |shell, _cx| {
                let started = crate::services::battery_worker::BatteryWorker::spawn();
                if let Some(worker) = shell
                    .failure_history
                    .record_start(crate::services::diagnostics::Worker::Battery, started)
                {
                    let _ = worker
                        .cmd_tx
                        .send(crate::services::battery_worker::BatteryCommand::Read);
                    shell.battery_worker = Some(worker);
                }
            });

            // Startup: spawn backlight worker.
            let _ = weak.update(cx, |shell, _cx| {
                let started = crate::services::backlight_worker::BacklightWorker::spawn();
                if let Some(worker) = shell
                    .failure_history
                    .record_start(crate::services::diagnostics::Worker::Backlight, started)
                {
                    let _ = worker
                        .cmd_tx
                        .send(crate::services::backlight_worker::BacklightCommand::Read);
                    shell.backlight_worker = Some(worker);
                }
            });

            // Startup: spawn serialized volume worker.
            let _ = weak.update(cx, |shell, _cx| {
                let started = crate::services::volume_worker::VolumeWorker::spawn();
                if let Some(worker) = shell
                    .failure_history
                    .record_start(crate::services::diagnostics::Worker::Volume, started)
                {
                    let _ = worker
                        .cmd_tx
                        .send(crate::services::volume_worker::VolumeCommand::Read);
                    shell.volume_worker = Some(worker);
                }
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
                    shell.poll_volume_results(cx);
                    // Poll tray worker (non-blocking).
                    if let Some(worker) = &shell.tray_worker {
                        while let Ok(result) = worker.result_rx.try_recv() {
                            match result {
                                crate::services::tray_worker::TrayResult::Watcher(claim) => {
                                    shell.tray_status = claim.into();
                                    cx.notify();
                                }
                                crate::services::tray_worker::TrayResult::RegistrationFailed(error) => {
                                    shell.tray_status = crate::services::diagnostics::RuntimeStatus::Unavailable(error);
                                    cx.notify();
                                }
                                crate::services::tray_worker::TrayResult::Items(items) => {
                                    shell.tray_dock.clear_trays();
                                    for (_, image) in std::mem::take(&mut shell.tray_images) {
                                        cx.drop_image(image, None);
                                    }
                                    for item in items {
                                        if let Some(image) = item.image {
                                            shell.tray_images.insert(item.entry.identity(), image);
                                        }
                                        shell.tray_dock.register_tray(item.entry);
                                    }
                                    cx.notify();
                                }
                                crate::services::tray_worker::TrayResult::Menu(request, result) => {
                                    if request == shell.tray_menu_request && let Some(menu) = &mut shell.tray_menu {
                                        menu.items = Some(result);
                                        cx.notify();
                                    }
                                }
                                crate::services::tray_worker::TrayResult::Activated => {
                                    cx.notify();
                                }
                                crate::services::tray_worker::TrayResult::ActivateFailed(
                                    error,
                                ) => {
                                    shell.osd.fail(Mishap::TrayItem, error, &mut shell.failure_history);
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
                                shell.osd.show(format!("Launched {name}"));
                                if shell.pending_picker_launch == Some(request) {
                                    shell.close_launcher(cx);
                                }
                                cx.notify();
                            }
                            crate::services::app_launcher::LauncherResult::Failed { id, message, request } => {
                                if shell.pending_picker_launch == Some(request) {
                                    shell.pending_picker_launch = None;
                                }
                                let name = shell
                                    .app_catalog
                                    .get(&id)
                                    .map(|entry| entry.name.clone())
                                    .unwrap_or_else(|| id.clone());
                                shell.osd.fail(Mishap::Launch { name }, message, &mut shell.failure_history);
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
                                            },
                                        );
                                    }
                                    cx.notify();
                                }
                                crate::services::mpris_worker::MediaResult::ActionConfirmed => {
                                    cx.notify();
                                }
                                crate::services::mpris_worker::MediaResult::ActionFailed(
                                    error,
                                ) => {
                                    shell.osd.fail(Mishap::Media, &error, &mut shell.failure_history);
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
                                            percentage: r.percentage,
                                            charging: r.charging,
                                            discharging: r.discharging,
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
                                        shell.osd.show(format!("Brightness {pct}%"));
                                    }
                                    shell.brightness_level = Some(pct);
                                    cx.notify();
                                }
                                crate::services::backlight_worker::BacklightResult::Unavailable => {
                                    shell.brightness_level = None;
                                    cx.notify();
                                }
                                crate::services::backlight_worker::BacklightResult::Error(e) => {
                                    shell.osd.fail(Mishap::Brightness, &e, &mut shell.failure_history);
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
                    // Expire the OSD notice and keep its pill in step.
                    shell.sync_osd(std::time::Instant::now(), cx);
                    // Detect notification changes.
                    let current_rev = shell
                        .notification_coordinator
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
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
                    Ok(Some(result)) => {
                        let Ok(save) =
                            weak.update(cx, |shell, cx| shell.show_wallpaper_result(result, cx))
                        else {
                            break;
                        };
                        if let Some(save) = save {
                            let _ = wallpaper_saves.try_send(save);
                        }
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

        let mut shell = Self::build_state(
            cx,
            tokens,
            startup,
            runtimes,
            session,
            preferred_output,
            crate::services::display_socket::DisplaySocket::from_env(),
        );
        if let Some(error) = sensors_failure {
            shell
                .failure_history
                .record_start_failure(crate::services::diagnostics::Worker::Sensors, &error);
        }
        if let Some(error) = manifest_error {
            warn!("{error}; using the built-in tokens");
            shell
                .failure_history
                .record("Load tokens.toml", crate::Error::from(error));
        }
        shell
    }

    /// Build the shell state on `runtimes` without starting runtime services.
    ///
    /// The production constructor starts each service after this state is
    /// built. Offline scenario tests use this path so they never contact a
    /// compositor, session bus, audio device, or power service. They start
    /// `runtimes` with [`StartupRuntimes::start_for_test`].
    #[cfg(test)]
    pub(in crate::ui) fn new_for_test(cx: &mut Context<Self>, runtimes: StartupRuntimes) -> Self {
        let startup = StartupSettings {
            shell: runtimes.shell_config.settings().clone(),
            wallpaper: runtimes.wallpaper.settings().clone(),
            clock: chrono::Local::now(),
            meniscus: Default::default(),
            manifest_error: None,
        };
        Self::build_state(
            cx,
            Tokens::default(),
            startup,
            runtimes,
            Session::disabled(),
            None,
            None,
        )
    }

    /// Build the common shell state used by production and offline tests.
    fn build_state(
        cx: &mut Context<Self>,
        tokens: Tokens,
        startup: StartupSettings,
        runtimes: StartupRuntimes,
        session: Session,
        preferred_output: Option<String>,
        display_socket: Option<crate::services::display_socket::DisplaySocket>,
    ) -> Self {
        let StartupSettings {
            shell: shell_config,
            clock,
            ..
        } = startup;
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
            coordinator: Coordinator::default(),
            session,
            status: ConnectionStatus::Connecting,
            availability: SessionAvailability::default(),
            generation: SessionGeneration::INITIAL,
            clock,
            overview: OverviewConfirmedState::default(),
            capture_controller: None,
            overview_panel: None,
            overview_panel_entity: None,
            overview_window_request: None,
            settings_entity: None,
            popup_backdrops: HashMap::new(),
            display_socket,
            system_menu_window: None,
            system_menu_entry: None,
            system_menu_request: None,
            system_scroll: system_menu::SystemScroll::default(),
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
            wallpaper_runtime: runtimes.wallpaper,
            wallpaper_user_apply_generation: None,
            brightness_level: None,
            display_brightness: Default::default(),
            keyboard_layout: None,
            keyboard_switch_pending: false,
            device_state: crate::services::device_state::DeviceServiceState::default(),
            network_status: crate::services::network::NetworkStatus::default(),
            weather: None,
            sensors: Default::default(),
            lock_keys: [false; 2],
            keep_awake: None,
            keep_awake_pending: false,
            volume_worker: None,
            osd: osd::Osd::default(),
            backlight_worker: None,
            battery_worker: None,
            media_worker: None,
            tray_worker: None,
            tray_menu: None,
            tray_menu_request: 0,
            tray_images: Default::default(),
            tray_status: crate::services::diagnostics::RuntimeStatus::Pending,
            tray_dock: crate::services::tray_dock_state::TrayDockState::default(),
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
            shell_config_runtime: runtimes.shell_config,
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
            failure_history: crate::services::diagnostics::FailureHistory::default(),
            notification_coordinator: std::sync::Arc::new(std::sync::Mutex::new(
                crate::services::notification_state::NotificationCoordinator::default(),
            )),
            capture_instance: 0,
            bar_window: None,
            drag_hidden_bar: None,
            tooltips: Default::default(),
            workspace_drag: workspace_drag::WorkspaceDrag::default(),
            drag_elasticity: workspace_drag::DEFAULT_ELASTICITY,
            bar_target: None,
            background_surfaces: std::collections::BTreeMap::new(),
            background_image: None,
            backdrops: Default::default(),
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

    /// The tokens before any surface's backdrop is known.
    #[cfg(test)]
    pub fn tokens(&self) -> &Tokens {
        &self.tokens
    }

    /// The tokens the layer surface `namespace` draws with, and whether they
    /// are still changing.
    ///
    /// Every translucent surface takes its tokens here, so one rule decides
    /// what each is checked against. While only the wallpaper is behind the
    /// surface, its tints rise only as far as the wallpaper there needs.
    /// Otherwise, and until the compositor has reported the surface, they
    /// rise for the assumed worst case. `output` names the surface's output
    /// when the caller knows it.
    pub fn backdrop_tokens(&self, namespace: &str, output: Option<&str>) -> (Tokens, bool) {
        match self.backdrops.backdrop(namespace, output, &self.tokens) {
            Some((backdrop, moving)) => (self.tokens.over(backdrop), moving),
            None => {
                self.session.refresh_surfaces();
                (self.tokens.clone(), false)
            }
        }
    }

    /// [`ShellApp::backdrop_tokens`] for a surface that is being drawn in
    /// `window`: it asks for another frame while the tokens are changing.
    pub fn surface_tokens(
        &self,
        namespace: &str,
        output: Option<&str>,
        window: &mut Window,
    ) -> Tokens {
        let (tokens, moving) = self.backdrop_tokens(namespace, output);
        if moving {
            window.request_animation_frame();
        }
        tokens
    }

    /// The tokens the bar draws with on its output.
    pub fn bar_tokens(&self, window: &mut Window) -> Tokens {
        self.surface_tokens(BAR_NAMESPACE, self.bar_output(), window)
    }

    /// The tokens the bar is moving to, for reporting what it draws.
    pub fn bar_backdrop_tokens(&self) -> Tokens {
        self.backdrop_tokens(BAR_NAMESPACE, self.bar_output()).0
    }

    /// The name of the output that carries the bar, when it is known.
    fn bar_output(&self) -> Option<&str> {
        self.bar_target.as_ref()?.monitor_name.as_deref()
    }

    /// Finish a change to the backdrops: poll the compositor's layout only
    /// while a window that moves could change a tint, measure the wallpaper
    /// regions they asked for on the background executor, and draw every
    /// surface again if a backdrop `changed`.
    fn backdrops_updated(&mut self, changed: bool, cx: &mut Context<Self>) {
        self.session
            .poll_surfaces(self.backdrops.window_can_change_tint());
        for (generation, wallpaper, region) in self.backdrops.take_queued() {
            let measuring = cx
                .background_executor()
                .spawn(async move { (generation, region, wallpaper.backdrop(region)) });
            cx.spawn(async move |weak, cx| {
                let measured = measuring.await;
                let _ = weak.update(cx, |shell, cx| {
                    let changed = shell.backdrops.set_measured(measured, &shell.tokens);
                    shell.backdrops_updated(changed, cx);
                });
            })
            .detach();
        }
        if changed {
            cx.notify();
            cx.refresh_windows();
        }
    }

    /// Tell the backdrops which wallpaper is shown and how it is fitted.
    fn sync_backdrop_wallpaper(&mut self, cx: &mut Context<Self>) {
        let fit = self.wallpaper_runtime.settings().fit;
        let changed =
            self.backdrops
                .set_wallpaper(self.background_image.as_ref(), fit, &self.tokens);
        self.backdrops_updated(changed, cx);
    }

    /// The confirmed compositor state.
    pub fn state(&self) -> &ShellState {
        self.coordinator.state()
    }

    /// The connection state shown in the status cluster.
    pub fn status(&self) -> &ConnectionStatus {
        &self.status
    }

    /// The workspace whose request failed, while the OSD pill says so.
    pub fn failed_workspace(&self) -> Option<WorkspaceId> {
        match self.osd.notice()?.failure()? {
            Mishap::Workspace(id) => Some(*id),
            _ => None,
        }
    }

    /// Record the coordinator's latest failure in the diagnostics history, and
    /// show it in the OSD pill.
    pub(in crate::ui) fn record_last_coordinator_failure(&mut self) {
        let Some(message) = self.coordinator.last_error().cloned() else {
            return;
        };
        let mishap = Mishap::from(self.coordinator.last_failed_action());
        self.osd.fail(mishap, message, &mut self.failure_history);
    }

    /// The local wall-clock time as `HH:MM`.
    pub fn time(&self) -> String {
        bar::format_time(self.clock, self.shell_config.shell.clock_format)
    }

    pub(in crate::ui) fn date(
        &self,
        display: crate::services::shell_config::DateDisplay,
    ) -> Option<String> {
        bar::format_date(self.clock, display)
    }

    /// Whether the overview panel is currently visible.
    pub fn overview_visible(&self) -> bool {
        self.overview.is_visible()
    }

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
                crate::Error::custom("the compositor snapshot is not live"),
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
                    message: crate::Error::custom_from_err(error).into(),
                });
                self.record_last_coordinator_failure();
                false
            }
        }
    }

    /// Toggle the overview panel. Showing starts the per-window capture stream;
    /// hiding stops it and returns focus.
    pub(in crate::ui) fn toggle_overview(&mut self, cx: &mut Context<Self>) {
        if self.overview.is_visible() || self.overview_window_request.is_some() {
            self.hide_overview(cx);
        } else {
            self.open_overview_panel(cx);
        }
    }

    pub(in crate::ui) fn dismiss_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.system_menu_window == Some(popup) {
            self.close_system_menu(cx);
        } else if self.clipboard_window == Some(popup) {
            self.close_clipboard_history(cx);
        } else if self.launcher_window == Some(popup) {
            self.close_launcher(cx);
        } else if self.overview_panel == Some(popup) {
            self.hide_overview(cx);
        } else if self.workspace_drag.window() == Some(popup) {
            self.close_workspace_drag(cx);
        }
    }

    pub(in crate::ui) fn observe_popup_closes(cx: &mut Context<Self>) {
        // An output can disappear while a popup is open. Release its backdrop
        // and clear the handle so the next request can open the popup again.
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
                        shell.workspace_drag.window(),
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
    }

    pub(in crate::ui) fn retract_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.launcher_window == Some(popup) {
            self.retract_launcher(false, cx);
        } else if self.system_menu_window == Some(popup) {
            self.retract_system_menu(false, cx);
        } else {
            let timing = emerge::Timing::new(&self.tokens);
            let retracting = if self.clipboard_window == Some(popup) {
                emerge::retract::<ClipboardHistoryWindow>(Some(popup), false, timing, cx)
            } else if self.overview_panel == Some(popup) {
                emerge::retract::<OverviewPanel>(Some(popup), false, timing, cx)
            } else {
                false
            };
            if !retracting {
                self.dismiss_popup(popup, cx);
            }
        }
    }

    fn watch_outside_click(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
        let Some(display) = self.display_socket.clone() else {
            return;
        };
        match crate::services::popup_backdrop::PopupBackdrop::start(display) {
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
            Err(error) => warn!("failed to start popup backdrop: {error:#}"),
        }
    }

    pub(in crate::ui) fn remove_popup(&mut self, popup: AnyWindowHandle, cx: &mut Context<Self>) {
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

    /// Place a frost panel's layer surface and return the motion it opens
    /// with. From a control, the panel emerges from `anchor`. Without one, a
    /// `right_aligned` panel opens under the bar's right end.
    pub(in crate::ui) fn overlay_motion(
        &mut self,
        options: &mut WindowOptions,
        namespace: &str,
        display_id: Option<DisplayId>,
        right_aligned: bool,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &App,
    ) -> emerge::Emerge {
        if self.availability.command_session().is_none() {
            return emerge::Emerge::settled();
        }
        self.configure_frost_overlay(options, namespace, display_id, right_aligned);
        options.window_background = WindowBackgroundAppearance::Transparent;
        let display = cx
            .displays()
            .into_iter()
            .find(|display| Some(display.id()) == display_id);
        let motion = match (anchor, display, options.window_bounds) {
            (Some(anchor), _, _) => anchor.place(options, &self.tokens),
            (None, Some(display), Some(bounds)) if right_aligned => {
                let output = self.logical_display_size(&*display);
                let desired = bounds.get_bounds().size;
                let top = px(bar::BAR_HEIGHT + 8.);
                let panel = size(
                    desired.width.min((output.width - px(24.)).max(px(1.))),
                    desired
                        .height
                        .min((output.height - top - px(12.)).max(px(1.))),
                );
                let card = Bounds::new(
                    gpui_kit::point(output.width - px(12.) - panel.width, top),
                    panel,
                );
                emerge::Emerge::placed(options, &*display, output, card, &self.tokens)
                    .with_opening()
            }
            _ => emerge::Emerge::new(None),
        };
        self.set_surface_card(namespace, &motion);
        motion
    }

    fn centered_overlay_motion(
        &mut self,
        options: &mut WindowOptions,
        namespace: &str,
        display_id: Option<DisplayId>,
        cx: &App,
    ) -> emerge::Emerge {
        if self.availability.command_session().is_none() {
            return emerge::Emerge::settled();
        }
        let Some(display) = cx
            .displays()
            .into_iter()
            .find(|display| Some(display.id()) == display_id)
        else {
            return self.overlay_motion(options, namespace, display_id, false, None, cx);
        };
        self.configure_frost_overlay(options, namespace, display_id, false);
        let motion = emerge::Emerge::centered(
            options,
            &*display,
            self.logical_display_size(&*display),
            &self.tokens,
        );
        self.set_surface_card(namespace, &motion);
        motion
    }

    /// Tell the backdrops where the card of the surface `namespace` sits on
    /// it, so its tint is checked against what is behind the card and not
    /// against what is behind the room for its shadow.
    pub(in crate::ui) fn set_surface_card(&mut self, namespace: &str, motion: &emerge::Emerge) {
        let margin = motion.margin();
        self.backdrops.set_card_inset(
            namespace,
            [margin.top, margin.right, margin.bottom, margin.left]
                .map(|side| f32::from(side).round() as i32),
        );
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
        match crate::services::clipboard_worker::ClipboardWorker::spawn() {
            Ok(worker) => {
                self.clipboard_worker = Some(worker);
                self.clipboard_status =
                    crate::services::clipboard_history::ClipboardStatus::Starting;
            }
            // The user can stop this worker and start it again, so its
            // status holds the reason instead of the startup record.
            Err(error) => {
                self.clipboard_status =
                    crate::services::clipboard_history::ClipboardStatus::Unavailable(
                        crate::services::diagnostics::Worker::Clipboard.start_failure(&error),
                    );
            }
        }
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
    pub(in crate::ui) fn toggle_clipboard_history(
        &mut self,
        anchor: Option<emerge::OverlayAnchor>,
        cx: &mut Context<Self>,
    ) {
        if self.clipboard_window.is_some() || self.clipboard_window_request.is_some() {
            if anchor.is_none()
                || !emerge::retract::<ClipboardHistoryWindow>(
                    self.clipboard_window,
                    true,
                    emerge::Timing::new(&self.tokens),
                    cx,
                )
            {
                self.close_clipboard_history(cx);
            }
        } else if self.clipboard_history_enabled() {
            self.show_clipboard_history(anchor, cx);
        } else {
            self.osd.show("Clipboard history is disabled");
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
        let request = DeferredWindowRequest::default();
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
            CLIPBOARD_NAMESPACE,
            self.bar_target.as_ref().map(|target| target.display_id),
            true,
            anchor,
            cx,
        );
        let captured: Rc<RefCell<Option<Entity<ClipboardHistoryView>>>> =
            Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        let captured_for_result = captured.clone();
        defer_window_open(
            cx,
            request,
            "clipboard history",
            options,
            move |window, cx| {
                let page = cx.new(|cx| {
                    ClipboardHistoryView::new(shell_entity.clone(), CLIPBOARD_NAMESPACE, window, cx)
                });
                *captured_for_open.borrow_mut() = Some(page.clone());
                cx.new(|_| ClipboardHistoryWindow::new(shell_entity, motion, page))
            },
            move |shell, handle| {
                shell.clipboard_window = Some(handle);
                shell.clipboard_entity = captured_for_result.borrow().clone();
                shell.clipboard_window_request = None;
            },
            |shell| {
                shell.clipboard_window_request = None;
                shell.osd.fail(
                    Mishap::Open(mishap::Surface::ClipboardHistory),
                    crate::Error::custom("could not open the layer surface"),
                    &mut shell.failure_history,
                );
            },
        );
    }

    fn retract_clipboard_history(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.clipboard_window {
            self.retract_popup(window, cx);
        }
    }

    /// Close the clipboard history window.
    pub(in crate::ui) fn close_clipboard_history(&mut self, cx: &mut Context<Self>) {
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
                Err(error) => self.failure_history.record(
                    "Clear clipboard history",
                    crate::Error::custom_from_err(error),
                ),
            }
        }
        if let Some(entity) = &self.clipboard_entity {
            entity.update(cx, |_view, cx| cx.notify());
        }
        self.osd.show("Clipboard history cleared");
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
        self.osd.show("Clipboard entry copied");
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
                self.failure_history.record(
                    "Adjust screen brightness",
                    crate::Error::custom_from_err(error),
                );
            }
        } else {
            self.failure_history.record(
                "Adjust screen brightness",
                crate::Error::custom("the brightness worker is not running"),
            );
        }
    }

    pub fn brightness_level(&self) -> Option<u8> {
        self.brightness_level
    }

    pub(in crate::ui) fn refresh_display_brightness(&mut self) {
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

    pub(in crate::ui) fn adjust_display_brightness(&mut self, output: &str, steps: i8) {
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

    /// Apply every result the volume worker has published since the last poll.
    pub(in crate::ui) fn poll_volume_results(&mut self, cx: &mut Context<Self>) {
        let Some(worker) = &self.volume_worker else {
            return;
        };
        while let Ok(result) = worker.result_rx.try_recv() {
            let adjusted = matches!(
                &result,
                crate::services::volume_worker::VolumeResult::Adjusted(_)
            );
            match result {
                crate::services::volume_worker::VolumeResult::Reading(r)
                | crate::services::volume_worker::VolumeResult::Adjusted(r) => {
                    let pct = r.percentage();
                    let changed =
                        self.device_state.volumes().next().is_some_and(|volume| {
                            volume.volume != pct || volume.is_muted() != r.muted
                        });
                    self.device_state
                        .set_volume("@DEFAULT_AUDIO_SINK@".to_owned(), pct);
                    self.device_state.set_muted("@DEFAULT_AUDIO_SINK@", r.muted);
                    if adjusted || changed {
                        self.osd.show(if r.muted {
                            "Volume muted".to_owned()
                        } else {
                            format!("Volume {pct}%")
                        });
                    }
                    self.volume_error = None;
                    cx.notify();
                }
                // The volume indicator and Diagnostics show this state. The
                // worker reports it on every poll, so it never reaches the OSD.
                crate::services::volume_worker::VolumeResult::Unavailable(error) => {
                    self.device_state.remove_volume("@DEFAULT_AUDIO_SINK@");
                    self.failure_history.record("Read or adjust volume", &error);
                    self.volume_error = Some(error);
                    cx.notify();
                }
                // The backend's own output stays in Diagnostics.
                crate::services::volume_worker::VolumeResult::AdjustFailed(error) => {
                    self.osd
                        .fail(Mishap::Volume, &error, &mut self.failure_history);
                    cx.notify();
                }
            }
        }
    }

    pub fn adjust_volume(&mut self, delta: i8) {
        if let Some(worker) = &self.volume_worker {
            if let Err(error) = worker
                .cmd_tx
                .send(crate::services::volume_worker::VolumeCommand::Adjust(delta))
            {
                self.failure_history
                    .record("Adjust volume", crate::Error::custom_from_err(error));
            }
        } else {
            self.failure_history.record(
                "Adjust volume",
                crate::Error::custom("the volume worker is not running"),
            );
        }
    }

    /// Request a confirmed play or pause toggle for one player.
    pub fn media_play_pause(&mut self, player: String) {
        if let Some(worker) = &self.media_worker {
            if let Err(error) =
                worker
                    .cmd_tx
                    .send(crate::services::mpris_worker::MediaCommand::PlayPause(
                        player,
                    ))
            {
                self.failure_history.record(
                    "Control media playback",
                    crate::Error::custom_from_err(error),
                );
            }
        } else {
            self.failure_history.record(
                "Control media playback",
                crate::Error::custom("the media worker is not running"),
            );
        }
    }

    pub fn keyboard_layout(&self) -> Option<&str> {
        self.keyboard_layout.as_deref()
    }

    pub fn device_state(&self) -> &crate::services::device_state::DeviceServiceState {
        &self.device_state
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
            })
            .collect();
        self.dock_apps = crate::services::dock::build_dock(
            &windows,
            &self.app_catalog,
            &self.shell_config.shell.dock_pins,
        );
    }

    pub(in crate::ui) fn toggle_dock_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let pinned = self
            .shell_config_runtime
            .desired()
            .shell
            .dock_pins
            .iter()
            .any(|pin| pin == id);
        self.set_dock_pin(id, !pinned, cx);
    }

    pub(in crate::ui) fn set_dock_pin(&mut self, id: &str, pinned: bool, cx: &mut Context<Self>) {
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
            self.osd
                .fail(Mishap::DockFavorites, &error, &mut self.failure_history);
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
        if let Some(window) = app.preferred_window(self.state().focused_window()) {
            self.request_window_action(WindowId::new(window.address.clone()), true);
            return;
        }
        if let Some(entry) = &app.desktop_entry {
            self.launch_desktop_entry(entry.clone(), false);
        }
    }

    pub(in crate::ui) fn toggle_keep_awake(&mut self, cx: &mut Context<Self>) {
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
                        let error = crate::Error::from(error);
                        shell
                            .osd
                            .fail(Mishap::KeepAwake, &error, &mut shell.failure_history);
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
        let result: crate::Result<()> = self
            .launcher_worker
            .as_ref()
            .ok_or_else(|| "the launcher worker is not running".into())
            .and_then(|worker| {
                worker
                    .cmd_tx
                    .send(crate::services::app_launcher::LauncherCommand::Launch {
                        id,
                        args: Vec::new(),
                        request,
                    })
                    .map_err(crate::Error::custom_from_err)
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
                self.failure_history.record(
                    "Activate system tray item",
                    crate::Error::custom_from_err(error),
                );
            }
        } else {
            self.failure_history.record(
                "Activate system tray item",
                crate::Error::custom("the system tray worker is not running"),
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
            Availability, ConnectionReport, DiagnosticsReport, FeatureReport, OutputReport, Worker,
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

        // Nothing starts a worker again after its start failed, so its feature
        // is unavailable whatever its own state says.
        let failed_to_start = |worker, feature: &str| {
            self.failure_history.start_failure(worker).map(|reason| {
                FeatureReport::new(feature, Availability::Unavailable, reason.to_string())
            })
        };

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
                    reason.to_string(),
                )
            }
            crate::services::clipboard_history::ClipboardStatus::TransferFailed(reason) => {
                FeatureReport::new(
                    "Clipboard history",
                    Availability::Degraded,
                    reason.to_string(),
                )
            }
        };
        features.push(clipboard);

        let (tracked, unread) = {
            let coordinator = self
                .notification_coordinator
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let state = coordinator.state();
            (state.tracked_count(), state.unread_count())
        };
        let notification_status = self
            .notification_status
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let notification_feature =
            FeatureReport::from_notification_status(&notification_status, tracked, unread);
        features.push(
            failed_to_start(Worker::Notifications, "Notifications").unwrap_or(notification_feature),
        );

        if self.shell_config.shell.show_tray {
            let visible_trays = self.tray_dock.trays().filter(|entry| entry.visible).count();
            let tray_feature = FeatureReport::from_tray_status(&self.tray_status, visible_trays);
            features.push(failed_to_start(Worker::Tray, "System tray").unwrap_or(tray_feature));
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
            features.push(
                failed_to_start(Worker::Launcher, "Application launcher").unwrap_or_else(|| {
                    FeatureReport::new(
                        "Application launcher",
                        Availability::Pending,
                        "Discovering XDG desktop entries",
                    )
                }),
            );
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
            features.push(
                failed_to_start(Worker::Media, "Media playback").unwrap_or_else(|| {
                    FeatureReport::new(
                        "Media playback",
                        Availability::Ready,
                        format!(
                            "{} active MPRIS players",
                            self.device_state.media_players().count()
                        ),
                    )
                }),
            );
        } else {
            features.push(FeatureReport::new(
                "Media playback",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        if self.shell_config.shell.show_volume {
            if let Some(row) = failed_to_start(Worker::Volume, "Volume") {
                features.push(row);
            } else if let Some(volume) = self.device_state.volumes().next() {
                features.push(FeatureReport::new(
                    "Volume",
                    Availability::Ready,
                    format!("{}% effective volume", volume.effective_volume()),
                ));
            } else if let Some(error) = &self.volume_error {
                features.push(FeatureReport::new(
                    "Volume",
                    Availability::Unavailable,
                    error.to_string(),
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
            let mut outputs = self.output_router.outputs().peekable();
            if let Some(row) = failed_to_start(Worker::Backlight, "Screen brightness") {
                features.push(row);
            } else if outputs.peek().is_none() || self.availability.command_session().is_none() {
                features.push(FeatureReport::new(
                    "Screen brightness",
                    Availability::Pending,
                    "Waiting for confirmed displays",
                ));
            } else {
                for output in outputs {
                    let (availability, detail) = match self.display_brightness.get(output.name()) {
                        Some(Ok(reading)) => (
                            Availability::Ready,
                            if reading.software {
                                format!("{}% (software)", reading.percent)
                            } else {
                                format!("{}%", reading.percent)
                            },
                        ),
                        Some(Err(error)) => (Availability::Unavailable, error.to_string()),
                        None => (Availability::Pending, "Checking display brightness".into()),
                    };
                    features.push(FeatureReport::new(
                        format!("Brightness · {}", output.name()),
                        availability,
                        detail,
                    ));
                }
            }
        } else {
            features.push(FeatureReport::new(
                "Screen brightness",
                Availability::Disabled,
                "Hidden by the Shell settings",
            ));
        }

        // The sensors thread and the network watcher have a row only when
        // they failed to start.
        features.extend(failed_to_start(Worker::Sensors, "Sensors"));
        features.extend(failed_to_start(Worker::Network, "Network"));

        if self.shell_config.shell.show_battery {
            if let Some(row) = failed_to_start(Worker::Battery, "Battery") {
                features.push(row);
            } else if let Some(battery) = self.device_state.battery() {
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
    ) -> crate::Result<u64> {
        config
            .shell
            .dock_pins
            .clone_from(&self.shell_config_runtime.desired().shell.dock_pins);
        match self.shell_config_runtime.apply(config) {
            Ok(generation) => Ok(generation),
            Err(error) => {
                self.failure_history.record("Apply shell settings", &error);
                Err(error)
            }
        }
    }

    /// Poll the configuration worker and apply one accepted or rejected result.
    pub(in crate::ui) fn poll_shell_config_result(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<crate::services::shell_config::ConfigResult> {
        let result = self.shell_config_runtime.poll_results()?;
        match &result {
            crate::services::shell_config::ConfigResult::Accepted(config) => {
                let appearance = config.appearance;
                let bar_output = config.shell.bar_output.clone();
                let clipboard_enabled = config.shell.clipboard_history;
                let was_clipboard_enabled = self.shell_config.shell.clipboard_history;
                self.shell_config = config.clone();
                self.refresh_dock();
                if let Some(launcher) = &self.launcher_entity {
                    launcher.update(cx, |_, cx| cx.notify());
                }
                self.tokens.set_preferences(appearance.to_preferences());
                self.sync_wallpaper_accent();
                if !config.shell.show_weather {
                    self.weather = None;
                }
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
                self.osd
                    .fail(Mishap::Settings, message.clone(), &mut self.failure_history);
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
    pub(in crate::ui) fn launcher_visible(&self) -> bool {
        self.launcher_window.is_some() || self.launcher_window_request.is_some()
    }

    /// Toggle the application launcher window.
    pub(in crate::ui) fn toggle_launcher(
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
        let request = DeferredWindowRequest::default();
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
                LAUNCHER_NAMESPACE,
                display_id,
                false,
                Some(anchor),
                cx,
            )
        } else if cx
            .displays()
            .into_iter()
            .any(|display| Some(display.id()) == display_id)
        {
            self.centered_overlay_motion(&mut options, LAUNCHER_NAMESPACE, display_id, cx)
        } else {
            emerge::Emerge::settled()
        };
        let captured: Rc<RefCell<Option<Entity<LauncherView>>>> = Rc::new(RefCell::new(None));
        let captured_for_open = captured.clone();
        let captured_for_result = captured.clone();
        let failure_reply = reply.clone();
        defer_window_open(
            cx,
            request,
            "launcher",
            options,
            move |window, cx| {
                let entity =
                    cx.new(|cx| LauncherView::new(shell_entity.clone(), window, cx, motion));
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
                shell.osd.fail(
                    Mishap::Open(mishap::Surface::Launcher),
                    crate::Error::custom("could not open the layer surface"),
                    &mut shell.failure_history,
                );
                if let Some(reply) = failure_reply {
                    let _ = reply.send("error: failed to open launcher".to_owned());
                }
            },
        );
    }

    fn retract_launcher(&mut self, toggle: bool, cx: &mut Context<Self>) {
        let timing = emerge::Timing::new(&self.tokens);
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
                            view.motion.toggle_retraction(timing);
                        } else {
                            view.motion.retract(timing);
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
    pub(in crate::ui) fn close_launcher(&mut self, cx: &mut Context<Self>) {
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
                Err(error) => self.failure_history.record(
                    "Apply wallpaper border",
                    crate::Error::custom_from_err(error),
                ),
            };
        }
    }

    /// Apply a static wallpaper image path with an explicit fit.
    pub fn apply_wallpaper_static_user_with(
        &mut self,
        path: String,
        fit: crate::services::wallpaper::WallpaperFit,
    ) -> u64 {
        let generation = self.wallpaper_runtime.apply_static_with(path, fit);
        self.wallpaper_user_apply_generation = Some(generation);
        generation
    }

    /// Apply slideshow settings (internal, no user flag).
    pub fn apply_wallpaper_slideshow(
        &mut self,
        folder: String,
        interval: u64,
    ) -> crate::Result<u64> {
        self.wallpaper_runtime.apply_slideshow(folder, interval)
    }

    /// Apply slideshow settings with an explicit fit and shuffle.
    pub fn apply_wallpaper_slideshow_user_with(
        &mut self,
        folder: String,
        interval: u64,
        fit: crate::services::wallpaper::WallpaperFit,
        shuffle: bool,
    ) -> crate::Result<u64> {
        match self
            .wallpaper_runtime
            .apply_slideshow_with(folder, interval, fit, shuffle)
        {
            Ok(generation) => {
                self.wallpaper_user_apply_generation = Some(generation);
                Ok(generation)
            }
            Err(error) => {
                self.failure_history
                    .record("Apply wallpaper slideshow", &error);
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
                warn!("wallpaper apply failed: {msg}");
            }
            Some(result)
        } else {
            None
        }
    }

    /// Show a successful wallpaper result on every background surface.
    ///
    /// A failed result keeps the shown wallpaper and reports the error. The
    /// method returns the generation and settings to save when the result
    /// answers the latest user apply.
    pub(in crate::ui) fn show_wallpaper_result(
        &mut self,
        result: crate::services::wallpaper_runtime::ApplyResult,
        cx: &mut Context<Self>,
    ) -> Option<(u64, crate::services::wallpaper::WallpaperSettings)> {
        match result {
            crate::services::wallpaper_runtime::ApplyResult::Success { wallpaper, .. } => {
                let previous = self.background_image.replace(wallpaper);
                self.sync_wallpaper_accent();
                self.sync_backdrop_wallpaper(cx);
                self.reconcile_background_surfaces(cx);
                if let Some(previous) = previous {
                    cx.drop_image(previous.render_image, None);
                }
                cx.notify();

                let generation = self.wallpaper_runtime.generation;
                (self.wallpaper_user_apply_generation == Some(generation))
                    .then(|| (generation, self.wallpaper_runtime.settings().clone()))
            }
            crate::services::wallpaper_runtime::ApplyResult::Failure(msg) => {
                warn!("wallpaper apply failed: {msg}");
                self.failure_history.record("Apply wallpaper", msg.clone());
                if let Some(entity) = &self.settings_entity {
                    let msg = format!("Error: {msg}");
                    entity.update(cx, |panel, cx| {
                        panel.pending = false;
                        panel.status = Some(msg);
                        cx.notify();
                    });
                }
                None
            }
        }
    }

    /// Get the notification unread count.
    pub fn notification_unread_count(&self) -> u32 {
        self.notification_coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .state()
            .unread_count()
    }

    /// Dispatch one local command request and send its bounded reply.
    pub(in crate::ui) fn dispatch_command_request(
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
    pub fn wallpaper_slideshow_active(&self) -> bool {
        self.wallpaper_runtime.slideshow_active
    }

    /// Close the overview panel window and drop its entity handle.
    pub(in crate::ui) fn close_overview_panel(&mut self, cx: &mut Context<Self>) {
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
    pub(in crate::ui) fn open_overview_panel(&mut self, cx: &mut Context<Self>) {
        if self.availability.command_session().is_some() {
            self.close_launcher(cx);
            self.close_clipboard_history(cx);
        }
        self.close_system_menu(cx);
        let request = DeferredWindowRequest::default();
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

        // Overview draws a solid surface. Skip the compositor blur surface and
        // the opening morph so the workspace controls are ready immediately.
        let motion = self
            .centered_overlay_motion(&mut options, OVERVIEW_NAMESPACE, display_id, cx)
            .without_blur();
        options.window_background = WindowBackgroundAppearance::Transparent;

        let preview = self.state().focused_window().cloned();
        let preview_status = match preview.as_ref() {
            Some(id) => self
                .start_overview_capture(id, cx)
                .err()
                .map(|error| error.to_string())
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
                        scroll: gpui_kit::ScrollHandle::new(),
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
                shell.overview.set_visible(true);
            },
            |shell| {
                shell.overview_window_request = None;
                shell.stop_capture();
                shell.osd.fail(
                    Mishap::Open(mishap::Surface::Overview),
                    crate::Error::custom("could not open the layer surface"),
                    &mut shell.failure_history,
                );
            },
        );
    }

    fn start_overview_capture(
        &mut self,
        id: &WindowId,
        cx: &mut Context<Self>,
    ) -> crate::Result<()> {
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
                        Some(reason.to_string())
                    }
                    CaptureStatus::SourceClosed => Some("The window closed".into()),
                    _ => None,
                });
                let frame = if let Some(frame) = frames.try_iter().last() {
                    cx.background_executor()
                        .spawn(async move { frame_to_render_image(&frame).ok() })
                        .await
                } else {
                    None
                };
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
    pub(in crate::ui) fn hide_overview(&mut self, cx: &mut Context<Self>) {
        self.stop_capture();
        self.close_overview_panel(cx);
        self.overview.set_visible(false);
        cx.notify();
    }

    /// Close the overview panel window and drop its entity handle.
    pub(in crate::ui) fn focused_display_id(&self, cx: &App) -> Option<DisplayId> {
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
                crate::Error::custom("the compositor snapshot is not live"),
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
                    message: crate::Error::custom_from_err(error).into(),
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
            self.osd.fail(
                Mishap::KeyboardLayout,
                crate::Error::custom("Keyboard layout requires a Hyprland connection"),
                &mut self.failure_history,
            );
            return;
        };
        match self.session.switch_keyboard_layout(session) {
            Ok(()) => self.keyboard_switch_pending = true,
            Err(error) => self.osd.fail(
                Mishap::KeyboardLayout,
                crate::Error::custom_from_err(error),
                &mut self.failure_history,
            ),
        }
    }

    /// Apply one update from the session runtime.
    pub(in crate::ui) fn handle_update(&mut self, update: SessionUpdate, cx: &mut Context<Self>) {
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
                    self.osd
                        .fail(Mishap::MoveWindow, reason, &mut self.failure_history);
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
                let connection_ended = crate::Error::custom("the compositor connection ended");
                let failed_requests = self.coordinator.fail_pending(&connection_ended);
                for request in failed_requests {
                    self.failure_history.record(
                        crate::services::diagnostics::action_label(&request.action),
                        &connection_ended,
                    );
                }
                self.monitor_refresh_in_flight = false;
                self.monitor_refresh_needed = false;
                // Teardown the overview panel and capture on disconnect.
                self.hide_overview(cx);
                self.close_workspace_drag(cx);
                self.keyboard_layout = None;
                self.keyboard_name = None;
                self.keyboard_switch_pending = false;
                self.display_brightness.clear();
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
                    Err(failure) => ActionResult::Failed {
                        action,
                        generation,
                        message: failure,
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
                        self.osd
                            .show(format!("Keyboard layout · {}", layout.layout));
                        self.keyboard_name = Some(layout.name);
                        self.keyboard_layout = Some(layout.layout);
                    }
                    Err(error) => {
                        self.osd
                            .fail(Mishap::KeyboardLayout, error, &mut self.failure_history)
                    }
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
            SessionUpdate::SurfaceLayout { layout } => {
                let changed = self.backdrops.set_layout(layout, &self.tokens);
                self.backdrops_updated(changed, cx);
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
                            warn!("failed to refresh compositor monitors: {error}");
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
            self.failure_history.record(
                "Refresh compositor outputs",
                crate::Error::custom_from_err(error),
            );
            warn!("failed to queue a compositor monitor refresh: {error}");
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
                size(px(target.logical_width), px(bar::BAR_HEIGHT)),
            ))),
            focus: false,
            show: true,
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: BAR_NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Top,
                anchor: layer_shell::Anchor::TOP
                    | layer_shell::Anchor::LEFT
                    | layer_shell::Anchor::RIGHT,
                exclusive_zone: Some(px(bar::BAR_HEIGHT)),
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
        self.close_tooltip(cx);
        self.close_notification_toast(cx);
        self.close_osd(cx);
        self.close_system_menu(cx);
        if let Some(window) = self.bar_window.take()
            && let Err(error) = window.update(cx, |_, window, _| window.remove_window())
        {
            warn!("failed to close the bar surface: {error:#}");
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

        let shared_render_image = self
            .background_image
            .as_ref()
            .map(|image| image.render_image.clone());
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
                    error!("failed to open background surface: {error:#}");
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
    pub(in crate::ui) fn logical_display_size(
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
                        window.resize(size(px(target.logical_width), px(bar::BAR_HEIGHT)));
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = window.window_handle();
        let hidden = self.bar_window == Some(handle) && self.workspace_drag.window().is_some();
        if hidden && self.drag_hidden_bar != Some(handle) {
            self.drag_hidden_bar = Some(handle);
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
            window.set_input_region(Some(&[]));
        } else if !hidden && self.drag_hidden_bar == Some(handle) {
            self.drag_hidden_bar = None;
            window.set_background_appearance(materials::glass_window_background(&self.tokens));
            window.set_input_region(None);
        }
        if hidden {
            div().size_full().into_any_element()
        } else {
            bar::render(self, window, cx).into_any_element()
        }
    }
}

/// The overview panel surface.
///
/// A workspace navigator with an optional preview of the previously focused window.
pub struct OverviewPanel {
    shell: Entity<ShellApp>,
    focus_handle: FocusHandle,

    /// Where the list is scrolled to. The list brings the control that
    /// takes the keyboard into view.
    scroll: gpui_kit::ScrollHandle,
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
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let shell = self.shell.read(cx);
        let state = shell.state();
        // The list clips its rows, so it keeps a focus ring's room around
        // them. Its place in the panel stays where it was.
        let room = px(controls::focus_room(
            controls::FocusShape::Rectangle,
            tokens,
        ));
        let list = div()
            .id("overview-workspaces")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .pl(room)
            .py(room)
            .pr_2();
        let mut list = controls::reveal_focus(list, &self.scroll);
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
                        ControlState::Selected
                    } else {
                        ControlState::Resting
                    },
                )
                .aria_selected(active)
                .aria_label(format!("Workspace {label}"))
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
                    .aria_label(title.clone())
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
        let panel_focus = self.focus_handle.clone();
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
                    // Tab reaches every workspace and window, as it does in
                    // the system menu.
                    "tab" => {
                        if event.keystroke.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                    }
                    // Enter on a control is that control's own activation.
                    // With no control focused it goes to the previewed window.
                    "enter" if panel_focus.is_focused(window) => {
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
                    .child(
                        div()
                            .w(px(216.) + room)
                            .min_h(px(0.))
                            .ml(-room)
                            .my(-room)
                            .child(list),
                    )
                    .child(preview),
            )
    }
}

impl Render for OverviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self
            .shell
            .read(cx)
            .surface_tokens(OVERVIEW_NAMESPACE, None, window);
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let content = div()
            .size_full()
            .font(materials::ui_font(cx))
            .child(self.content(&tokens, cx));
        self.motion.panel(window, &tokens, content)
    }
}

/// Noninteractive background surface for wallpaper rendering.
pub struct BackgroundSurface {
    render_image: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    image_size: Option<(u32, u32)>,
    fit: crate::services::wallpaper::WallpaperFit,
}

impl BackgroundSurface {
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
        let image_size = size(px(width as f32), px(height as f32));
        let fitted = wallpaper_size(self.fit, viewport, image_size);
        let overscan = wallpaper_overscan(fitted, image_size);
        // The clip has the fitted size. The image's own edges, which GPUI
        // blends with the empty space beside them, fall outside it.
        surface.child(
            div()
                .w(fitted.width)
                .h(fitted.height)
                .flex_none()
                .relative()
                .overflow_hidden()
                .child(
                    img(gpui_kit::ImageSource::Render(image.clone()))
                        .absolute()
                        .left(-overscan.width / 2.)
                        .top(-overscan.height / 2.)
                        .w(fitted.width + overscan.width)
                        .h(fitted.height + overscan.height)
                        .object_fit(gpui_kit::ObjectFit::Fill),
                ),
        )
    }
}

/// How much larger than `fitted` a wallpaper is drawn on each axis, in whole
/// pixels that the two sides share evenly.
///
/// GPUI enlarges an image with a linear sampler and no padding around it, so
/// the pixels within half an image pixel of the image's edge blend with the
/// empty space beside it and turn partly transparent. On an axis that
/// enlarges the image, each side gets that half image pixel, rounded up to a
/// whole pixel, and one pixel more for an edge that falls between two
/// pixels. An axis that draws the image at its own size or smaller gets
/// none.
pub(in crate::ui) fn wallpaper_overscan(
    fitted: gpui_kit::Size<gpui_kit::Pixels>,
    image: gpui_kit::Size<gpui_kit::Pixels>,
) -> gpui_kit::Size<gpui_kit::Pixels> {
    let axis = |fitted: gpui_kit::Pixels, image: gpui_kit::Pixels| {
        if image <= px(0.) || fitted <= image {
            return px(0.);
        }
        let image_pixel = fitted / image;
        px(2. * ((image_pixel / 2.).ceil() + 1.))
    };
    size(
        axis(fitted.width, image.width),
        axis(fitted.height, image.height),
    )
}

pub(in crate::ui) fn wallpaper_size(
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

/// Runtime information displayed inside the system menu.
pub(in crate::ui) struct DiagnosticsView {
    shell: Entity<ShellApp>,
}

impl DiagnosticsView {
    pub(in crate::ui) fn new(shell: Entity<ShellApp>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self { shell }
    }
}

impl Render for DiagnosticsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self
            .shell
            .read(cx)
            .surface_tokens(system_menu::NAMESPACE, None, window);
        let (_, ink, secondary) = materials::frost_palette(&tokens);
        let elasticity = self.shell.read(cx).drag_elasticity;
        let elasticity_button = |id, text, delta: i8| {
            materials::control(id, &tokens, ControlState::Resting)
                .aria_label(if delta < 0 {
                    "Decrease drag elasticity"
                } else {
                    "Increase drag elasticity"
                })
                .child(text)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.shell.update(cx, |shell, cx| {
                        shell.drag_elasticity =
                            shell.drag_elasticity.saturating_add_signed(delta).min(100);
                        cx.notify();
                    });
                    cx.notify();
                }))
        };
        let drag_motion = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().child("Window shrink elasticity"))
            .child(elasticity_button("drag-elasticity-down", "−", -10))
            .child(
                div()
                    .min_w(px(32.))
                    .text_center()
                    .child(format!("{elasticity}%")),
            )
            .child(elasticity_button("drag-elasticity-up", "+", 10));
        let report = self.shell.read(cx).diagnostics_report();
        let accent = materials::to_rgba(tokens.accent_ink);
        let row = || {
            div()
                .flex()
                .px_2()
                .py_1()
                .rounded(px(tokens.inset_radius()))
                .bg(
                    materials::resolve_style(ControlState::Resting, MaterialType::Utility, &tokens)
                        .0,
                )
        };

        let status_row = |name: String, color, status: &'static str, detail: String| {
            row()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_color(ink).text_size(px(12.)).child(name))
                        .child(
                            div()
                                .text_color(color)
                                .text_size(px(11.))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(status),
                        ),
                )
                .child(div().text_color(secondary).text_size(px(11.)).child(detail))
        };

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
                let mut detail = output
                    .logical_width
                    .map(|width| format!("{width} logical px"))
                    .unwrap_or_else(|| "logical width pending".to_owned());
                if !flags.is_empty() {
                    detail.push_str(" · ");
                    detail.push_str(&flags.join(", "));
                }
                outputs = outputs.child(
                    row()
                        .items_center()
                        .justify_between()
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
                                .child(detail),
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
            features = features.child(status_row(
                feature.name.clone(),
                status_color,
                feature.availability.label(),
                feature.detail.clone(),
            ));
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
                    row()
                        .flex_col()
                        .gap_1()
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
                                .child(failure.message.to_string()),
                        ),
                );
            }
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(status_row(
                "Compositor connection".into(),
                connection_color,
                report.connection.availability.label(),
                report.connection.detail,
            ))
            .child(
                div()
                    .id("diagnostics-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(drag_motion)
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
                    .child("The report refreshes from confirmed runtime state"),
            )
    }
}

/// Clipboard history in a frost panel of its own, opened from the bar.
///
/// It shows a `ClipboardHistoryView` under a title, and Escape retracts it.
pub struct ClipboardHistoryWindow {
    shell: Entity<ShellApp>,
    pub(in crate::ui) motion: emerge::Emerge,
    page: Entity<ClipboardHistoryView>,
}

impl ClipboardHistoryWindow {
    fn new(
        shell: Entity<ShellApp>,
        motion: emerge::Emerge,
        page: Entity<ClipboardHistoryView>,
    ) -> Self {
        Self {
            shell,
            motion,
            page,
        }
    }

    fn request_close(&self, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            shell.update(cx, |shell, cx| shell.retract_clipboard_history(cx));
        });
    }
}

impl emerge::EmergeView for ClipboardHistoryWindow {
    fn motion(&mut self) -> &mut emerge::Emerge {
        &mut self.motion
    }
}

impl Render for ClipboardHistoryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self
            .shell
            .read(cx)
            .surface_tokens(CLIPBOARD_NAMESPACE, None, window);
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let (_, ink, _) = materials::frost_palette(&tokens);
        let content = emerge::frost_surface(&tokens, cx)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .on_key_down(
                cx.listener(|view, event: &gpui_kit::KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.as_str();
                    if key.eq_ignore_ascii_case("escape") {
                        view.request_close(cx);
                    } else if key.eq_ignore_ascii_case("tab") {
                        // Tab reaches every entry and the button, as it does
                        // in the system menu.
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
                    .text_color(ink)
                    .text_size(px(18.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Clipboard History"),
            )
            .child(div().flex_1().min_h(px(0.)).child(self.page.clone()));
        self.motion.panel(window, &tokens, content)
    }
}

/// Clipboard history page.
///
/// The view keeps its selection in memory and uses the platform clipboard for
/// the copy action. Up and Down select entries, Enter copies the selected
/// entry, and Delete clears the history. The system menu shows it as one of
/// its pages, and `ClipboardHistoryWindow` shows it in a panel of its own.
/// Escape reaches whichever of the two holds the page.
pub struct ClipboardHistoryView {
    shell: Entity<ShellApp>,

    /// The namespace of the frost surface that shows the page.
    namespace: &'static str,
    pub(in crate::ui) selected_index: usize,
    focus_handle: FocusHandle,

    /// The focus handles of the listed entries.
    pub(in crate::ui) rows: RowFocus,

    /// Where the list is scrolled to. The list brings the entry that takes
    /// the keyboard into view.
    pub(in crate::ui) scroll: gpui_kit::ScrollHandle,

    /// Keeps the keyboard interception alive while the page is shown.
    _key_subscription: Subscription,
}

/// Keyboard actions owned by the clipboard history page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClipboardKey {
    Down,
    Up,
    Enter,
    Clear,
}

impl ClipboardKey {
    fn from_key(key: &str) -> Option<Self> {
        match key.to_ascii_lowercase().as_str() {
            "down" | "arrowdown" => Some(Self::Down),
            "up" | "arrowup" => Some(Self::Up),
            "enter" | "return" => Some(Self::Enter),
            "delete" => Some(Self::Clear),
            _ => None,
        }
    }
}

impl ClipboardHistoryView {
    /// Build the page for the frost surface `namespace` that shows it.
    pub(in crate::ui) fn new(
        shell: Entity<ShellApp>,
        namespace: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_view = cx.weak_entity();
        let focused = focus_handle.clone();
        let key_subscription = cx.intercept_keystrokes(move |event, window, cx| {
            // The page takes its keys while it, an entry, or its button has
            // the keyboard.
            if !focused.contains_focused(window, cx) {
                return;
            }
            let Some(key) = ClipboardKey::from_key(&event.keystroke.key) else {
                return;
            };
            // Enter on an entry or on the button is that control's own
            // activation, as Space is.
            if key == ClipboardKey::Enter && !focused.is_focused(window) {
                return;
            }
            let handled = weak_view
                .update(cx, |view, cx| view.handle_key(key, window, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
        Self {
            shell,
            namespace,
            selected_index: 0,
            focus_handle,
            rows: RowFocus::default(),
            scroll: gpui_kit::ScrollHandle::new(),
            _key_subscription: key_subscription,
        }
    }

    /// Select the entry `delta` entries on, and give it the keyboard, which
    /// brings it into view.
    fn move_selection(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.shell.read(cx).clipboard_history().len();
        self.selected_index = next_selection_index(self.selected_index, len, delta);
        self.rows.resize(len, cx);
        if let Some(handle) = self.rows.handles.get(self.selected_index) {
            handle.focus(window, cx);
        }
    }

    fn copy_selected(&mut self, cx: &mut Context<Self>) {
        let index = self.selected_index;
        self.shell.update(cx, |shell, cx| {
            shell.copy_clipboard_entry(index, cx);
        });
    }

    /// Clear the history. The shell tells this page to draw again when it
    /// has, so it runs after the update of the page that asked for it.
    fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.selected_index = 0;
        let shell = self.shell.clone();
        cx.defer(move |cx| shell.update(cx, |shell, cx| shell.clear_clipboard_history(cx)));
    }

    fn handle_key(
        &mut self,
        key: ClipboardKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            ClipboardKey::Down => self.move_selection(1, window, cx),
            ClipboardKey::Up => self.move_selection(-1, window, cx),
            ClipboardKey::Enter => self.copy_selected(cx),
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (tokens, entries, status, enabled) = {
            let shell = self.shell.read(cx);
            let entries: Vec<String> = shell
                .clipboard_history()
                .entries()
                .map(|entry| entry.preview(120))
                .collect();
            (
                shell.surface_tokens(self.namespace, None, window),
                entries,
                shell.clipboard_status().clone(),
                shell.clipboard_history_enabled(),
            )
        };
        let (_, _, secondary) = materials::frost_palette(&tokens);
        self.rows.resize(entries.len(), cx);
        // The entry Tab stops on becomes the selection, so the arrow keys go
        // on from it.
        if let Some(row) = self.rows.focused(window) {
            self.selected_index = row;
        }
        if self.selected_index >= entries.len() {
            self.selected_index = entries.len().saturating_sub(1);
        }

        // The list clips its entries, so it keeps a focus ring's room around
        // them.
        let list = div()
            .id("clipboard-history-list")
            .role(Role::ListBox)
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        let list = controls::ring_room(list, controls::FocusShape::Rectangle, &tokens);
        let mut list = controls::reveal_focus(list, &self.scroll);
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
                ControlState::Selected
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
            let row = div()
                .id(format!("clipboard-entry-{index}"))
                .debug_selector(move || format!("clipboard-entry-{index}"))
                .track_focus(&self.rows.handles[index])
                .role(Role::ListBoxOption)
                .aria_label(preview.clone())
                .aria_selected(selected)
                .px_2()
                .py_1()
                .rounded(px(tokens.inset_radius()))
                .flex()
                .flex_shrink_0()
                .items_center()
                .bg(background)
                .text_color(text)
                .text_size(px(13.0))
                // A row keeps its edge, drawn or not, so the ring stands the
                // same distance off every row.
                .border_1()
                .border_color(border.unwrap_or(background))
                .cursor_pointer()
                .when(selected, |row| row.font_weight(gpui_kit::FontWeight::BOLD))
                .when(!selected, |row| {
                    row.hover(move |style| style.bg(hover_background))
                })
                .on_click(on_copy)
                .child(preview.clone());
            list = list.child(controls::focus_ring(row, tokens.inset_radius(), &tokens));
        }

        let on_clear = cx.listener(|view, _, _, cx| view.clear_history(cx));
        let clear_button =
            materials::control("clear-clipboard-history", &tokens, ControlState::Resting)
                .debug_selector(|| "clear-clipboard-history".to_owned())
                .aria_label("Clear history")
                .flex_shrink_0()
                .on_click(on_clear)
                .child("Clear history");

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .track_focus(&self.focus_handle)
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
                        .map_or_else(|| "Stored only in memory".to_owned(), ToString::to_string),
                ),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_color(secondary)
                            .text_size(px(11.0))
                            .min_w(px(0.))
                            .child("↑/↓ select · Enter copy · Delete clear"),
                    )
                    .child(clear_button),
            )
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
    pub(in crate::ui) motion: emerge::Emerge,
    search: Entity<gpui_kit::component::input::InputState>,
    pub(in crate::ui) query: String,
    pub(in crate::ui) selected_id: Option<String>,
    scroll: gpui_kit::UniformListScrollHandle,

    /// The focus handles of the listed rows.
    pub(in crate::ui) rows: RowFocus,

    /// Intercepts launcher keys before the text input consumes them.
    _key_subscription: Subscription,
}

/// A focus handle for each row of a list, so that Tab stops on a row, the
/// row draws the focus ring, and the list's selection follows the keyboard.
#[derive(Default)]
pub(in crate::ui) struct RowFocus {
    handles: Vec<FocusHandle>,
}

impl RowFocus {
    /// Keep one handle for each of `len` rows.
    fn resize(&mut self, len: usize, cx: &App) {
        self.handles.truncate(len);
        while self.handles.len() < len {
            self.handles
                .push(cx.focus_handle().tab_index(0).tab_stop(true));
        }
    }

    /// The row that has the keyboard.
    pub(in crate::ui) fn focused(&self, window: &Window) -> Option<usize> {
        self.handles
            .iter()
            .position(|handle| handle.is_focused(window))
    }
}

/// One launcher row prepared for rendering.
#[derive(Clone, Debug)]
pub(in crate::ui) struct LauncherItem {
    pub(in crate::ui) id: String,
    name: String,
    icon_path: Option<std::path::PathBuf>,
}

/// Keyboard actions owned by the launcher window.
#[derive(Clone, Debug, Eq, PartialEq)]
enum LauncherKey {
    Down,
    Up,
    Enter,
    Escape,

    /// Tab, or Shift+Tab when `back`.
    Tab {
        back: bool,
    },

    /// A character to type. Space is not one: it activates a row.
    Text(String),
}

impl LauncherKey {
    fn from_keystroke(keystroke: &gpui_kit::Keystroke) -> Option<Self> {
        match keystroke.key.to_ascii_lowercase().as_str() {
            "down" | "arrowdown" => Some(Self::Down),
            "up" | "arrowup" => Some(Self::Up),
            "enter" | "return" => Some(Self::Enter),
            "escape" | "esc" => Some(Self::Escape),
            "tab" => Some(Self::Tab {
                back: keystroke.modifiers.shift,
            }),
            "space" => None,
            _ => {
                let modifiers = keystroke.modifiers;
                let plain = !(modifiers.control || modifiers.alt || modifiers.platform);
                keystroke
                    .key_char
                    .clone()
                    .filter(|text| plain && !text.chars().any(char::is_control))
                    .map(Self::Text)
            }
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
                let query = state.read(cx).value().to_string();
                view.set_query(query, cx);
            },
        )
        .detach();

        let key_subscription = {
            let weak_view = cx.weak_entity();
            cx.intercept_keystrokes(move |event, window, cx| {
                let Some(key) = LauncherKey::from_keystroke(&event.keystroke) else {
                    return;
                };
                let handled = weak_view
                    .update(cx, |view, cx| view.handle_key(key, window, cx))
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                }
            })
        };

        Self {
            shell,
            motion,
            search,
            query: String::new(),
            selected_id: None,
            scroll: gpui_kit::UniformListScrollHandle::new(),
            rows: RowFocus::default(),
            _key_subscription: key_subscription,
        }
    }

    /// Filter the list by `query`, and select its first row. The field also
    /// reports focus moving to a row and back, which leaves the query as it
    /// was and so must not move the selection.
    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if query == self.query {
            return;
        }
        self.query = query;
        self.selected_id = None;
        self.scroll.scroll_to_item(0, gpui_kit::ScrollStrategy::Top);
        cx.notify();
    }

    /// Type `text` into the query from a row, and give the query the
    /// keyboard, so that typing filters wherever the keyboard is.
    fn type_into_query(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search.update(cx, |state, cx| {
            state.focus(window, cx);
            state.insert(text, window, cx);
            state.value().to_string()
        });
        self.set_query(query, cx);
    }

    pub(in crate::ui) fn matching_items(&self, cx: &gpui_kit::App) -> Vec<LauncherItem> {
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

    /// Select the row `delta` rows on. The keyboard goes with the selection
    /// when a row has it, and stays in the query otherwise.
    fn move_selection(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.matching_items(cx);
        let selection = next_selection_index(self.selected_position(&items), items.len(), delta);
        let keyboard_on_row = self.rows.focused(window).is_some();
        self.select_row(selection, &items, keyboard_on_row, window, cx);
    }

    /// Move the keyboard to the next stop, or the one before when `back`.
    /// The stops are the query and then every row in order, drawn or not:
    /// the list draws only the rows in view, so the window's own tab order
    /// would end at the last of those.
    fn move_focus(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.matching_items(cx);
        // Stop 0 is the query, and stop n is row n - 1.
        let current = self.rows.focused(window).map_or(0, |row| row + 1);
        let delta = if back { -1 } else { 1 };
        match next_selection_index(current, items.len() + 1, delta).checked_sub(1) {
            Some(row) => self.select_row(row, &items, true, window, cx),
            None => self.search.update(cx, |state, cx| state.focus(window, cx)),
        }
    }

    /// Select `row`, scroll it into view, and give it the keyboard when
    /// `focus`.
    fn select_row(
        &mut self,
        row: usize,
        items: &[LauncherItem],
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = items.get(row) else {
            return;
        };
        self.selected_id = Some(item.id.clone());
        self.scroll
            .scroll_to_item(row, gpui_kit::ScrollStrategy::Nearest);
        self.rows.resize(items.len(), cx);
        if focus && let Some(handle) = self.rows.handles.get(row) {
            handle.focus(window, cx);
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

    /// Act on a launcher key, and say whether the launcher took it. It
    /// takes one only while the query or a row has the keyboard.
    fn handle_key(
        &mut self,
        key: LauncherKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let on_row = self.rows.focused(window).is_some();
        if !on_row && !self.search.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        match key {
            LauncherKey::Down => self.move_selection(1, window, cx),
            LauncherKey::Up => self.move_selection(-1, window, cx),
            // Enter on a row is that row's own activation, as Space is.
            LauncherKey::Enter if on_row => return false,
            LauncherKey::Enter => self.launch_selected(cx),
            LauncherKey::Escape => self.request_close(cx),
            LauncherKey::Tab { back } => self.move_focus(back, window, cx),
            // The query takes its own typing.
            LauncherKey::Text(_) if !on_row => return false,
            LauncherKey::Text(text) => self.type_into_query(text, window, cx),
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
        let tokens = self
            .shell
            .read(cx)
            .surface_tokens(LAUNCHER_NAMESPACE, None, window);
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let (_, ink, secondary) = materials::frost_palette(&tokens);
        let search_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        let items = self.matching_items(cx);
        let total = items.len();
        self.rows.resize(total, cx);
        let row_focus = self.rows.handles.clone();
        let search_focus = self.search.read(cx).focus_handle(cx);
        // The list clips its rows, so it keeps a focus ring's room around
        // them.
        let room = controls::focus_room(controls::FocusShape::Rectangle, &tokens);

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
                        ControlState::Selected
                    } else {
                        ControlState::Resting
                    };
                    let (background, border, selected_ink) =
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

                    // The row's stand-in for an icon: the first letter of
                    // its name on a paper tile.
                    let initial = item
                        .name
                        .chars()
                        .next()
                        .map(|character| character.to_ascii_uppercase())
                        .unwrap_or('?');
                    let tile_fill = materials::resolve_style(
                        ControlState::Resting,
                        MaterialType::Paper,
                        tokens,
                    )
                    .0;
                    let letter_tile = move || {
                        div()
                            .size(px(28.0))
                            .rounded(px(6.0))
                            .bg(tile_fill)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(secondary)
                            .text_size(px(12.0))
                            .child(initial.to_string())
                            .debug_selector(|| "launcher-letter-tile".to_owned())
                            .into_any_element()
                    };
                    // An entry without an icon gets the tile, and so does one
                    // whose icon file cannot be read or decoded.
                    let icon = match item.icon_path.clone() {
                        Some(path) => gpui_kit::img(gpui_kit::ImageSource::from(path))
                            .size(px(28.0))
                            .object_fit(gpui_kit::ObjectFit::Contain)
                            .with_fallback(letter_tile)
                            .into_any_element(),
                        None => letter_tile(),
                    };

                    let radius = tokens.radii.concentric(tokens.inset_radius(), room);
                    let search_focus = search_focus.clone();
                    let row = div()
                        .id(format!("launch-{}", item.id))
                        .debug_selector(move || format!("launcher-row-{index}"))
                        .track_focus(&row_focus[index])
                        .role(Role::ListBoxOption)
                        .aria_label(item.name.clone())
                        .aria_selected(selected)
                        .w_full()
                        .px_2()
                        .min_h(px(36.))
                        .flex_shrink_0()
                        .rounded(px(radius))
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(if selected { background } else { resting })
                        .border_1()
                        .border_color(if selected || tokens.preferences().high_contrast {
                            border.unwrap_or(resting)
                        } else {
                            gpui_kit::rgba(0)
                        })
                        .text_color(if selected { selected_ink } else { ink })
                        .text_size(px(14.0))
                        .when(selected, |row| row.font_weight(gpui_kit::FontWeight::BOLD))
                        .cursor_pointer()
                        .when(!selected, |row| {
                            row.hover(move |style| style.bg(hover_background))
                        })
                        .on_click(on_launch)
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            // Pinning leaves the keyboard in the query.
                            window.prevent_default();
                            search_focus.focus(window, cx);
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
                        });
                    controls::focus_ring(row, radius, tokens)
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .w_full()
        .flex_1()
        .min_h(px(0.))
        .p(px(room));

        let content = div()
            .size_full()
            .font(materials::ui_font(cx))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                controls::field(search_focused, &tokens)
                    .min_h(px(34.))
                    .shadow_sm()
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
                        .id("launcher-results")
                        .role(Role::ListBox)
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.))
                        .rounded(px(tokens.inset_radius()))
                        .border_1()
                        .border_color(rim.unwrap_or_else(|| materials::bar_edge(&tokens)))
                        .bg(fill)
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

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_app_next_selection_index_wraps_at_both_ends() -> Result<()> {
        // -- Exec & Check
        assert_eq!(next_selection_index(0, 3, 1), 1);
        assert_eq!(next_selection_index(2, 3, 1), 0);
        assert_eq!(next_selection_index(0, 3, -1), 2);
        assert_eq!(next_selection_index(0, 0, 1), 0);

        Ok(())
    }

    #[test]
    fn test_app_launcher_key_from_keystroke_reads_keys_and_the_tab_direction() -> Result<()> {
        // -- Setup & Fixtures
        let key = |text: &'static str| -> Result<Option<LauncherKey>> {
            let keystroke = gpui_kit::Keystroke::parse(text)?;
            Ok(LauncherKey::from_keystroke(&keystroke))
        };

        // -- Exec & Check
        assert_eq!(key("down")?, Some(LauncherKey::Down));
        assert_eq!(key("up")?, Some(LauncherKey::Up));
        assert_eq!(key("enter")?, Some(LauncherKey::Enter));
        assert_eq!(key("escape")?, Some(LauncherKey::Escape));
        assert_eq!(key("tab")?, Some(LauncherKey::Tab { back: false }));
        assert_eq!(key("shift-tab")?, Some(LauncherKey::Tab { back: true }));
        // A key types only when it carries a character, and Space never
        // does: it activates a row.
        assert_eq!(key("a")?, None);
        let typed = |key: &str, text: &str| gpui_kit::Keystroke {
            key: key.to_owned(),
            key_char: Some(text.to_owned()),
            ..Default::default()
        };
        assert_eq!(
            LauncherKey::from_keystroke(&typed("a", "a")),
            Some(LauncherKey::Text("a".to_owned()))
        );
        assert_eq!(LauncherKey::from_keystroke(&typed("space", " ")), None);

        Ok(())
    }

    #[test]
    fn test_app_clipboard_key_from_key_normalizes() -> Result<()> {
        // -- Exec & Check
        assert_eq!(ClipboardKey::from_key("Down"), Some(ClipboardKey::Down));
        assert_eq!(ClipboardKey::from_key("arrowup"), Some(ClipboardKey::Up));
        assert_eq!(ClipboardKey::from_key("ENTER"), Some(ClipboardKey::Enter));
        assert_eq!(ClipboardKey::from_key("Escape"), None);
        assert_eq!(ClipboardKey::from_key("Delete"), Some(ClipboardKey::Clear));
        assert_eq!(ClipboardKey::from_key("a"), None);

        Ok(())
    }
}

// endregion: --- Tests
