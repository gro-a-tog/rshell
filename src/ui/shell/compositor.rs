//! The confirmed compositor state, the requests the views send, and the session's updates.

use gpui_kit::{App, Context, DisplayId};
use log::warn;

use crate::domain::{Action, ActionResult, ShellState, WindowId, WorkspaceId};
use crate::services::session::SessionUpdate;
use crate::services::state_sync::{ConnectionStatus, apply_event, apply_monitors, apply_snapshot};
use crate::ui::osd::Mishap;
use crate::ui::shell::{ShellApp, display_for_output};

impl ShellApp {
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

    /// Ask the compositor to focus a specific window by address.
    ///
    /// The confirmed selection does not move here. It moves when the
    /// compositor reports the new active window.
    pub fn request_window(&mut self, id: WindowId) -> bool {
        self.request_window_action(id, false)
    }

    pub(super) fn request_window_action(&mut self, id: WindowId, toggle_dock: bool) -> bool {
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

    pub fn keyboard_layout(&self) -> Option<&str> {
        self.keyboard_layout.as_deref()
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
    pub(super) fn request_monitor_refresh(&mut self) {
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
}
