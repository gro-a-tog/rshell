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
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, DisplayEvent, DisplayId, Entity, PlatformDisplay,
    Render, Subscription, Window, WindowBounds, WindowOptions, layer_shell, prelude::*, px, size,
};
use uuid::Uuid;

use crate::application::Coordinator;
use crate::domain::{Action, ActionResult, SessionGeneration, ShellState, WorkspaceId};
use crate::services::hyprland::Snapshot;
use crate::services::session::{Session, SessionConfig, SessionUpdate};
use crate::services::state_sync::{ConnectionStatus, apply_event, apply_snapshot};
use crate::theme::{Tokens, materials};
use crate::top_bar;

/// Namespace of the bar's layer-shell surface.
const BAR_NAMESPACE: &str = "rshell-bar";

/// Environment variable that names the preferred Hyprland output.
const OUTPUT_ENV: &str = "RSHELL_OUTPUT";

/// How long the shell waits for the compositor before it opens the bar
/// without compositor information.
const BAR_OPEN_FALLBACK_MS: u64 = 750;

/// The rshell application root.
pub struct ShellApp {
    tokens: Tokens,
    coordinator: Coordinator,
    session: Session,
    status: ConnectionStatus,
    runtime_session: Option<u64>,
    generation: SessionGeneration,
    time: String,
    bar_window: Option<AnyWindowHandle>,
    bar_display: Option<DisplayId>,
    /// The logical width of the bar surface, in logical pixels.
    bar_width: Option<f32>,
    /// The logical width of every known output, from the compositor snapshot.
    output_widths: BTreeMap<String, f32>,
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
            runtime_session: None,
            generation: SessionGeneration::INITIAL,
            time,
            bar_window: None,
            bar_display: None,
            bar_width: None,
            output_widths: BTreeMap::new(),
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

    /// The local wall-clock time as `HH:MM`.
    pub fn time(&self) -> &str {
        &self.time
    }

    /// Ask the compositor to focus a workspace.
    ///
    /// The confirmed selection does not move here. It moves when the
    /// compositor reports the new active workspace.
    pub fn request_workspace(&mut self, id: WorkspaceId) -> bool {
        let Some(session) = self.runtime_session else {
            return false;
        };
        let request = match self.coordinator.begin_action(Action::FocusWorkspace(id)) {
            Ok(request) => request,
            Err(_) => return false,
        };
        if self.session.focus_workspace(session, request.id, id) {
            return true;
        }
        self.coordinator.apply_result(ActionResult::Failed {
            action: request.id,
            generation: request.generation,
            message: "the compositor command queue closed".to_owned(),
        });
        false
    }

    /// Apply one update from the session runtime.
    fn handle_update(&mut self, update: SessionUpdate, cx: &mut Context<Self>) {
        match update {
            SessionUpdate::Connected { session } => {
                if self.runtime_session == Some(session) {
                    return;
                }
                // A new connection means a new session. Every reference from
                // the old session is dropped before the fresh snapshot lands.
                self.runtime_session = Some(session);
                self.generation = self.coordinator.reconnect();
                self.status = ConnectionStatus::Connecting;
                cx.notify();
            }
            SessionUpdate::Snapshot { session, snapshot } => {
                if self.runtime_session != Some(session) {
                    return;
                }
                apply_snapshot(self.coordinator.state_mut(), &snapshot);
                self.status = ConnectionStatus::Connected;
                self.remember_output_widths(&snapshot);
                self.sync_bar_output(cx);
                cx.notify();
            }
            SessionUpdate::Event { session, event } => {
                if self.runtime_session != Some(session) {
                    return;
                }
                apply_event(self.coordinator.state_mut(), &event);
                cx.notify();
            }
            SessionUpdate::Disconnected {
                session,
                reason,
                retrying,
            } => {
                // The first attempt fails before any session is live. The bar
                // still has to show that the compositor is unavailable.
                if self.runtime_session.is_some_and(|live| live != session) {
                    return;
                }
                self.status = ConnectionStatus::Unavailable { reason, retrying };
                cx.notify();
            }
            SessionUpdate::CommandFinished {
                session,
                action,
                result,
            } => {
                if self.runtime_session != Some(session) {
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
        }
    }

    /// The window options for the bar surface on the preferred output.
    fn bar_window_options(&self, cx: &App) -> Option<(WindowOptions, DisplayId)> {
        let displays = cx.displays();
        if displays.is_empty() {
            return None;
        }
        let display = self
            .bar_display
            .and_then(|id| displays.iter().find(|display| display.id() == id).cloned())
            .or_else(|| displays.first().cloned())?;
        let display_id = display.id();
        let bounds = display.bounds();
        // A layer surface is measured in logical pixels. The compositor scales
        // it to the output, so the surface must ask for the logical width.
        let width = self.bar_width.unwrap_or(f32::from(bounds.size.width));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                bounds.origin,
                size(px(width), px(top_bar::BAR_HEIGHT)),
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
            display_id: Some(display_id),
            // The compositor blurs what is behind the surface. The bar draws
            // its Meniscus tint on top of that blur. Power saving and the
            // solid fallbacks ask for no blur.
            window_background: materials::glass_window_background(&self.tokens),
            app_id: Some("rshell".to_owned()),
            ..Default::default()
        };
        Some((options, display_id))
    }

    /// Close the bar surface.
    fn close_bar_surface(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = self.bar_window.take()
            && let Err(error) = window.update(cx, |_, window, _| window.remove_window())
        {
            eprintln!("rshell: failed to close the bar surface: {error:#}");
        }
        self.bar_display = None;
        self.bar_width = None;
    }

    /// Remember the logical width of every output in the snapshot.
    ///
    /// The compositor reports the pixel size and the scale of each output.
    /// The layer surface needs the logical size, or it overflows a scaled
    /// output.
    fn remember_output_widths(&mut self, snapshot: &Snapshot) {
        self.output_widths.clear();
        for monitor in &snapshot.monitors {
            let scale = if monitor.scale > 0.0 {
                monitor.scale
            } else {
                1.0
            };
            let width = monitor.width as f32 / scale as f32;
            self.output_widths.insert(monitor.name.clone(), width);
        }
    }

    /// The output that should carry the bar.
    ///
    /// `RSHELL_OUTPUT` wins. Without it the focused monitor wins, and the
    /// first monitor is the last fallback.
    fn preferred_monitor(&self) -> Option<String> {
        if let Some(name) = &self.preferred_output {
            return Some(name.clone());
        }
        let state = self.coordinator.state();
        let focused = state
            .outputs()
            .find(|output| output.is_focused())
            .map(|output| output.id().as_str().to_owned());
        focused.or_else(|| {
            state
                .outputs()
                .next()
                .map(|output| output.id().as_str().to_owned())
        })
    }

    /// Move the bar to the preferred output when that output changes.
    fn sync_bar_output(&mut self, cx: &mut Context<Self>) {
        let displays = cx.displays();
        if displays.is_empty() {
            return;
        }

        // The configured output wins, then the focused output, then the first
        // output the compositor reports.
        let (display, name) = self
            .preferred_monitor()
            .and_then(|name| {
                display_for_output(&displays, &name).map(|display| (display, Some(name)))
            })
            .unwrap_or_else(|| (displays.first().cloned().expect("a display"), None));

        let width = name
            .and_then(|name| self.output_widths.get(&name).copied())
            .unwrap_or_else(|| f32::from(display.bounds().size.width));

        if self.bar_display == Some(display.id()) && self.bar_width == Some(width) {
            return;
        }

        // The fallback surface opens before the first snapshot, so its width
        // can differ from the compositor's logical width at fractional scale.
        // Resize the existing surface instead of closing it. Closing the last
        // window would end the application before the deferred reopen.
        if self.bar_display == Some(display.id())
            && let Some(window) = self.bar_window.as_ref()
        {
            let resized = window
                .update(cx, |_, window, _| {
                    window.resize(size(px(width), px(top_bar::BAR_HEIGHT)));
                })
                .is_ok();
            if resized {
                self.bar_width = Some(width);
                return;
            }
        }

        self.close_bar_surface(cx);
        self.bar_display = Some(display.id());
        self.bar_width = Some(width);

        // The window renders this entity as its root. Opening it now would
        // render the entity while the entity is being updated. The open runs
        // after the current update ends.
        let entity = cx.entity();
        cx.defer(move |cx| open_bar_surface(&entity, cx));
    }

    /// React to an output change.
    fn handle_display_event(&mut self, event: DisplayEvent, cx: &mut Context<Self>) {
        match event {
            DisplayEvent::Removed(display_id) => {
                if self.bar_display == Some(display_id) {
                    self.close_bar_surface(cx);
                    self.sync_bar_output(cx);
                }
            }
            DisplayEvent::Added(_) | DisplayEvent::Changed { .. } => {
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
    let Some((options, display_id)) = entity.read(cx).bar_window_options(cx) else {
        eprintln!("rshell: the compositor reported no outputs; the bar stays closed");
        return;
    };

    match cx.open_window(options, move |_window, _cx| entity.clone()) {
        Ok(handle) => {
            let handle = AnyWindowHandle::from(handle);
            entity.update(cx, |shell, _cx| {
                shell.bar_window = Some(handle);
                shell.bar_display = Some(display_id);
            });
            eprintln!(
                "rshell: bar opened on display_id={display_id:?} namespace={BAR_NAMESPACE} exclusive_zone={}",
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
