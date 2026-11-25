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

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, DisplayChanges, DisplayEvent, DisplayId, Entity,
    IntoElement, MouseButton, PlatformDisplay, Render, Subscription, Window, WindowBounds,
    WindowOptions, div, img, layer_shell, prelude::*, px, rgba, size,
};
use uuid::Uuid;

use crate::application::Coordinator;
use crate::capture::{
    CaptureController, CaptureOptions, CaptureStatus, CapturedFrame, frame_to_render_image,
};
use crate::domain::{Action, ActionResult, SessionGeneration, ShellState, WindowId, WorkspaceId};
use crate::services::output_router::OutputRouter;
use crate::services::overview_state::OverviewCoordinator;
use crate::services::session::{Session, SessionConfig, SessionUpdate};
use crate::services::state_sync::{
    ConnectionStatus, SessionAvailability, apply_event, apply_monitors, apply_snapshot,
};
use crate::theme::{Tokens, materials};
use crate::top_bar;

/// Namespace of the bar's layer-shell surface.
const BAR_NAMESPACE: &str = "rshell-bar";

/// Environment variable that names the preferred Hyprland output.
const OUTPUT_ENV: &str = "RSHELL_OUTPUT";

/// How long the shell waits for the compositor before it opens the bar
/// without compositor information.
const BAR_OPEN_FALLBACK_MS: u64 = 750;

/// How often the capture polling task checks for new frames and statuses.
const CAPTURE_POLL_INTERVAL_MS: u64 = 50;

/// The output, display, and logical width that identify one bar surface.
#[derive(Clone, Debug, PartialEq)]
struct BarTarget {
    monitor_name: Option<String>,
    display_id: DisplayId,
    logical_width: f32,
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
    overview_window: Option<WindowId>,
    overview_identifier: Option<String>,
    /// Trusted address → toplevel identifier mapping, built from compositor
    /// discovery events. Only entries with a unique (app_id, title) match are
    /// stored, so two windows sharing an app ID and title never collide.
    address_to_identifier: BTreeMap<WindowId, String>,
    /// Whether capture is bound to the exact toplevel identifier for the
    /// selected window. Frames are only accepted when this is true.
    capture_verified: bool,
    /// Capture instance counter, incremented on every capture start or
    /// retarget. The poller captures this value at spawn time and rejects
    /// frames and statuses from replaced workers.
    capture_instance: u64,
    bar_window: Option<AnyWindowHandle>,
    bar_target: Option<BarTarget>,
    bar_open_pending: bool,
    output_router: OutputRouter,
    monitor_refresh_in_flight: bool,
    monitor_refresh_needed: bool,
    preferred_output: Option<String>,
    _display_subscription: Subscription,
}

impl ShellApp {
    /// Build the application state and start the background runtime.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let tokens = Tokens::from_environment();
        let session = Session::start(SessionConfig::from_env());
        let updates = session.receiver();
        let time = top_bar::current_time();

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
                        shell.time = top_bar::current_time();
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

        let preferred_output = std::env::var(OUTPUT_ENV)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());

        let entity = cx.entity();
        let subscription = cx.observe_displays(move |event, cx| {
            entity.update(cx, |shell, cx| shell.handle_display_event(event, cx));
        });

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
            overview_window: None,
            overview_identifier: None,
            address_to_identifier: BTreeMap::new(),
            capture_verified: false,
            capture_instance: 0,
            bar_window: None,
            bar_target: None,
            bar_open_pending: false,
            output_router: OutputRouter::default(),
            monitor_refresh_in_flight: false,
            monitor_refresh_needed: false,
            preferred_output,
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
            return false;
        };

        let request = match self
            .coordinator
            .begin_action(Action::ActivateWindow(id.clone()))
        {
            Ok(request) => request,
            Err(_) => return false,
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

    /// Show the overview panel for the focused compositor window.
    ///
    /// Capture is bound to the selected window's unique toplevel identifier.
    /// Discovery and capture are separate: discovery events build the
    /// address→identifier mapping, but capture only starts once we know the
    /// exact identifier for the selected window. Frames are only accepted
    /// when `capture_verified` is true, so another window's pixels can never
    /// appear on the selected card. If the compositor cannot supply a unique
    /// identifier for the window, the card stays explicitly unavailable.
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
        self.capture_verified = false;
        self.capture_instance = self.capture_instance.saturating_add(1);
        let instance = self.capture_instance;

        // If we already know the exact toplevel identifier for this window,
        // start targeted capture immediately. Otherwise start in discovery
        // mode (no target filter) and retarget once discovery uniquely maps
        // this window's address to an identifier. Frames are not accepted
        // until capture_verified becomes true.
        let identifier = self.address_to_identifier.get(&window_id).cloned();
        let options = CaptureOptions {
            target_app_id: None,
            target_identifier: identifier.clone(),
        };
        match CaptureController::start(options) {
            Ok((controller, frames, statuses)) => {
                self.capture_controller = Some(controller);
                self.capture_verified = identifier.is_some();
                self.spawn_capture_polling(cx, frames, statuses, instance);
            }
            Err(error) => {
                eprintln!("rshell: failed to start capture: {error}");
                self.capture_controller = None;
                self.capture_verified = false;
                if let Some(panel) = self.overview_panel_entity.as_ref() {
                    panel.update(cx, |panel, cx| {
                        panel.set_unavailable(format!("capture start failed: {error}"), cx);
                    });
                }
            }
        }

        // Open the overview panel surface on the focused output. Only mark
        // the overview visible after the panel opens successfully, so a
        // failed open never leaves a false visible state.
        let panel_opened = self.open_overview_panel(cx, &window_id);
        if panel_opened {
            self.overview.show_confirmed();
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
        self.capture_verified = false;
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
    /// Frames are only accepted when capture is verified (the exact toplevel
    /// identifier for the selected window is known) and when the frame comes
    /// from the current capture instance. Frames from a replaced worker, a
    /// previous capture session, or an unverified discovery-mode stream are
    /// discarded so another window's pixels can never appear on the card.
    fn accept_capture_frame(
        &mut self,
        instance: u64,
        frame: CapturedFrame,
        cx: &mut Context<Self>,
    ) {
        if instance != self.capture_instance {
            // This poller belongs to a replaced capture worker; ignore its
            // frames so stale pixels cannot touch the current card.
            return;
        }
        if !self.capture_verified {
            return;
        }
        let Some(window_id) = &self.overview_window else {
            return;
        };

        // Only accept frames when we have a verified identifier for this exact
        // window, so another window's pixels can never appear on the card.
        if !self.address_to_identifier.contains_key(window_id) {
            return;
        }
        let address = window_id.as_str().to_owned();

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        // Store in confirmed overview state.
        self.overview
            .state_mut()
            .set_frame(&address, frame.bytes.clone(), now_ms);

        // Forward to the panel for rendering.
        if let Some(panel) = self.overview_panel_entity.as_ref() {
            panel.update(cx, |panel, cx| {
                panel.accept_frame(frame, cx);
            });
        }
        cx.notify();
    }

    /// Accept a capture status event.
    ///
    /// `instance` is the capture-instance counter captured when this poller
    /// was spawned. If a later retarget/hide/reopen incremented
    /// `capture_instance`, events from the replaced worker are rejected.
    ///
    /// `ToplevelDiscovered` builds the address→identifier mapping, but only
    /// when the (app_id, title) match is unique across all confirmed windows.
    /// Two windows sharing an app ID and title never collide.
    /// `TargetSelected` confirms the bound toplevel and marks capture verified
    /// only when we know the exact identifier for the selected window.
    /// `Unavailable` shows an explicit card state. `SourceClosed`/`Error` tear
    /// down capture.
    fn accept_capture_status(
        &mut self,
        instance: u64,
        status: CaptureStatus,
        cx: &mut Context<Self>,
    ) -> bool {
        if instance != self.capture_instance {
            // This poller belongs to a replaced capture worker; ignore its
            // events so stale frames/statuses cannot touch the current card.
            return false;
        }
        if self.capture_controller.is_none() {
            return false;
        }

        match status {
            CaptureStatus::ToplevelDiscovered {
                app_id,
                title,
                identifier,
            } => {
                // Build the address→identifier mapping, but only when the
                // (app_id, title) pair matches exactly one confirmed window.
                // Two windows sharing an app ID and title are ambiguous and
                // must not produce a mapping.
                if let Some(identifier) = identifier.as_deref() {
                    let matches: Vec<WindowId> = self
                        .state()
                        .windows()
                        .filter(|window| {
                            window.app_id() == app_id.as_deref()
                                && window.title() == title.as_deref().unwrap_or("")
                        })
                        .map(|window| window.id().clone())
                        .collect();

                    if matches.len() == 1 {
                        let window_id = matches.into_iter().next().unwrap();
                        self.address_to_identifier
                            .insert(window_id, identifier.to_owned());
                    }
                }

                // If we are targeting a specific window and just learned its
                // identifier uniquely, retarget capture to it.
                if let Some(window_id) = &self.overview_window
                    && self.overview_identifier.is_none()
                    && let Some(identifier) = &identifier
                    && let Some(bound) = self.address_to_identifier.get(window_id)
                    && bound == identifier
                {
                    self.overview_identifier = Some(identifier.clone());
                    self.retarget_capture(cx, instance, identifier.clone());
                }
                false
            }
            CaptureStatus::TargetSelected {
                app_id,
                title,
                identifier,
            } => {
                // Record the address→identifier mapping only when the match is
                // unique.
                if let Some(identifier) = &identifier {
                    let matches: Vec<(WindowId, String)> = self
                        .state()
                        .windows()
                        .filter(|window| {
                            window.app_id() == app_id.as_deref()
                                && window.title() == title.as_deref().unwrap_or("")
                        })
                        .map(|window| (window.id().clone(), window.id().as_str().to_owned()))
                        .collect();

                    if matches.len() == 1 {
                        let (window_id, address) = matches.into_iter().next().unwrap();
                        self.address_to_identifier
                            .insert(window_id, identifier.clone());
                        self.capture_target_address = Some(address);
                    }
                }

                // Mark capture verified only when we know the exact
                // identifier for the selected window.
                if let Some(window_id) = &self.overview_window {
                    self.capture_verified = self.address_to_identifier.contains_key(window_id);
                }

                // Forward to the panel so it can show the bound target.
                if let Some(panel) = self.overview_panel_entity.as_ref() {
                    panel.update(cx, |panel, cx| {
                        panel.set_target(app_id, title, identifier.clone(), cx);
                    });
                }
                false
            }
            CaptureStatus::Unavailable { reason } => {
                eprintln!("rshell: capture unavailable: {reason}");
                self.capture_verified = false;
                if let Some(panel) = self.overview_panel_entity.as_ref() {
                    panel.update(cx, |panel, cx| {
                        panel.set_unavailable(reason, cx);
                    });
                }
                false
            }
            CaptureStatus::SourceClosed => {
                self.capture_controller = None;
                self.capture_target_address = None;
                self.capture_verified = false;
                if let Some(panel) = self.overview_panel_entity.as_ref() {
                    panel.update(cx, |panel, cx| {
                        panel.set_unavailable("capture source closed".to_owned(), cx);
                    });
                }
                false
            }
            CaptureStatus::Error(message) => {
                eprintln!("rshell: capture error: {message}");
                self.capture_controller = None;
                self.capture_target_address = None;
                self.capture_verified = false;
                if let Some(panel) = self.overview_panel_entity.as_ref() {
                    panel.update(cx, |panel, cx| {
                        panel.set_unavailable(message, cx);
                    });
                }
                false
            }
            _ => false,
        }
    }

    /// Retarget the capture stream to a specific toplevel identifier.
    ///
    /// Stops the current capture and starts a new one bound to the given
    /// identifier. Used once the address→identifier mapping is learned.
    /// Increments the capture instance so events from the old worker are
    /// rejected by its poller.
    fn retarget_capture(&mut self, cx: &mut Context<Self>, old_instance: u64, identifier: String) {
        // Only retarget if this poller is still the current one.
        if old_instance != self.capture_instance {
            return;
        }

        self.stop_capture();
        match CaptureController::start(CaptureOptions {
            target_app_id: None,
            target_identifier: Some(identifier.clone()),
        }) {
            Ok((controller, frames, statuses)) => {
                self.capture_controller = Some(controller);
                self.capture_verified = true;
                self.overview_identifier = Some(identifier.clone());
                self.spawn_capture_polling(cx, frames, statuses, self.capture_instance);
            }
            Err(error) => {
                eprintln!("rshell: failed to retarget capture: {error}");
                self.capture_controller = None;
                self.capture_verified = false;
                if let Some(panel) = self.overview_panel_entity.as_ref() {
                    panel.update(cx, |panel, cx| {
                        panel.set_unavailable(format!("capture retarget failed: {error}"), cx);
                    });
                }
            }
        }
    }

    /// Start the background task that polls capture frames and statuses.
    ///
    /// Captures `instance` at spawn time. The poller rejects frames and
    /// statuses from a replaced worker by comparing against
    /// `capture_instance`. Stopping the worker cannot stall the UI: the stop
    /// flag is set and the join handle is dropped, detaching the worker which
    /// checks the flag after startup.
    fn spawn_capture_polling(
        &mut self,
        cx: &mut Context<Self>,
        frames: Receiver<CapturedFrame>,
        statuses: Receiver<CaptureStatus>,
        instance: u64,
    ) {
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(CAPTURE_POLL_INTERVAL_MS))
                    .await;

                while let Ok(frame) = frames.try_recv() {
                    if weak
                        .update(cx, |shell, cx| {
                            shell.accept_capture_frame(instance, frame, cx)
                        })
                        .is_err()
                    {
                        return;
                    }
                }

                while let Ok(status) = statuses.try_recv() {
                    let should_stop = match weak.update(cx, |shell, cx| {
                        shell.accept_capture_status(instance, status, cx)
                    }) {
                        Ok(should_stop) => should_stop,
                        Err(_) => return,
                    };
                    if should_stop {
                        return;
                    }
                }
            }
        })
        .detach();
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
            return false;
        };

        let request = match self.coordinator.begin_action(Action::FocusWorkspace(id)) {
            Ok(request) => request,
            Err(_) => return false,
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
                false
            }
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
                self.output_router.replace_monitors(&snapshot.monitors);
                self.status = ConnectionStatus::Connected;
                self.sync_bar_output(cx);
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
                    _ => None,
                };

                apply_event(self.coordinator.state_mut(), &event);
                if let Some(needs_refresh) = monitor_change {
                    if needs_refresh {
                        self.request_monitor_refresh();
                    }
                    self.sync_bar_output(cx);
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
                self.coordinator
                    .fail_pending("the compositor connection ended");
                self.monitor_refresh_in_flight = false;
                self.monitor_refresh_needed = false;
                // Teardown the overview panel and capture on disconnect.
                self.stop_capture();
                self.close_overview_panel(cx);
                self.overview_window = None;
                self.overview_identifier = None;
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
                let outcome = match result {
                    Ok(()) => ActionResult::Completed { action, generation },
                    Err(message) => ActionResult::Failed {
                        action,
                        generation,
                        message,
                    },
                };
                self.coordinator.apply_result(outcome);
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
                        }
                        Err(error) => {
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
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
            }
            DisplayEvent::Added(_) => {
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
            }
            DisplayEvent::Changed { changes, .. } if changes.contains(DisplayChanges::BOUNDS) => {
                self.request_monitor_refresh();
                self.sync_bar_output(cx);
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
    target_app_id: Option<String>,
    target_title: Option<String>,
    target_identifier: Option<String>,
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
            target_app_id: None,
            target_title: None,
            target_identifier: None,
            unavailable: None,
        }
    }

    /// Accept a captured frame and render it.
    fn accept_frame(&mut self, frame: CapturedFrame, cx: &mut Context<Self>) {
        self.frame = Some(frame);
        self.unavailable = None;
        cx.notify();
    }

    /// Record the bound capture target for display.
    fn set_target(
        &mut self,
        app_id: Option<String>,
        title: Option<String>,
        identifier: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.target_app_id = app_id;
        self.target_title = title;
        self.target_identifier = identifier;
        cx.notify();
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

            let title = self
                .target_title
                .clone()
                .unwrap_or_else(|| self.window_id.as_str().to_owned());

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
