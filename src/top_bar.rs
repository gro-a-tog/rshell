//! Top bar view.
//!
//! Renders the shell's top bar: workspace strip (left), bounded active-window
//! title (center), clock and status cluster (right). Built on plain Rust state
//! (S03 domain) and theme tokens (S05).

use gpui_kit::{Div, IntoElement, Render, div, prelude::*, px};

use crate::application::Coordinator;
use crate::domain::{SessionGeneration, WorkspaceId};
use crate::services::hyprland::HyprlandAdapter;
use crate::services::overview_state::OverviewCoordinator;
use crate::services::state_sync::HyprlandStateSync;
use crate::theme::{ControlState as UiState, MaterialType, Tokens, materials};
use std::io::{self, BufRead};
use std::os::unix::net::UnixStream;
use std::time::Duration;
use rustix::event::{poll, PollFd, PollFlags};

/// Maximum active-window title length before truncation.
const MAX_TITLE_CHARS: usize = 60;

/// The top bar surface.
pub struct TopBarView {
    tokens: Tokens,
    sync: HyprlandStateSync<UnixStream>,
    overview_coordinator: OverviewCoordinator,
    overview_visible: bool,
    time: String,
}

/// Connect to the Hyprland IPC socket and take an initial snapshot.
fn hyprland_sync() -> HyprlandStateSync<UnixStream> {
    let stream = match hyprland_socket_path().and_then(|path| UnixStream::connect(&path).ok()) {
        Some(stream) => stream,
        None => return empty_sync(),
    };

    let mut events = Vec::new();

    // Poll for initial data with a 2 second timeout (Hyprland sends state on connect)
    let mut poll_fd = PollFd::new(&stream, PollFlags::IN);
    match poll(&mut [poll_fd], Some(&rustix::event::Timespec { tv_sec: 2, tv_nsec: 0 })) {
        Ok(n) if n > 0 => {
            // Data is available, read it all non-blocking
            let _ = stream.set_nonblocking(true);
            let mut reader = io::BufReader::new(&stream);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
                        if let Some((name, payload)) = trimmed.split_once(">>") {
                            events.push((name.to_owned(), payload.to_owned()));
                        }
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
        }
        _ => {} // timeout or error, no initial data
    }

    eprintln!("[rshell] read {} initial Hyprland events", events.len());

    let adapter = HyprlandAdapter::new(stream, SessionGeneration::INITIAL);
    let mut sync = HyprlandStateSync::new(adapter);
    for (name, payload) in events {
        eprintln!("[rshell] Hyprland event: {} >> {}", name, payload);
        sync.apply_event_line(&name, &payload);
    }
    sync
}

/// Return an empty sync when there is no Hyprland instance to connect to.
fn empty_sync() -> HyprlandStateSync<UnixStream> {
    let (stream, _peer) = UnixStream::pair().expect("unix stream pair");
    let adapter = HyprlandAdapter::new(stream, SessionGeneration::INITIAL);
    HyprlandStateSync::new(adapter)
}

/// Resolve the Hyprland IPC socket path from environment variables.
fn hyprland_socket_path() -> Option<String> {
    let xdg = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    Some(format!("{xdg}/hypr/{signature}/.socket2.sock"))
}

impl TopBarView {
    pub fn new(tokens: Tokens) -> Self {
        Self {
            tokens,
            sync: hyprland_sync(),
            overview_coordinator: OverviewCoordinator::new(),
            overview_visible: false,
            time: current_time(),
        }
    }

    /// Advance the displayed time (called by a timer).
    pub fn tick(&mut self) {
        self.time = current_time();
    }

    /// Set the time directly (useful for tests).
    pub fn set_time(&mut self, time: impl Into<String>) {
        self.time = time.into();
    }

    /// The coordinator (and hence confirmed shell state).
    pub fn coordinator(&self) -> &Coordinator {
        self.sync.coordinator()
    }

    pub fn coordinator_mut(&mut self) -> &mut Coordinator {
        self.sync.coordinator_mut()
    }
}

impl Render for TopBarView {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl IntoElement {
        let tokens = &self.tokens;
        let (_bg, _border, text) =
            materials::resolve_style(UiState::Resting, MaterialType::Ambient, tokens);

        let state = self.sync.state();
        let active_window = state.focused_window().and_then(|id| state.window(id));
        let title = active_window
            .map(|w| truncate_title(w.title()))
            .unwrap_or_else(|| "No active window".to_owned());

        let focused_workspace = active_window
            .and_then(|w| w.workspace())
            .or_else(|| state.active_workspace());

        let workspaces: Vec<crate::domain::Workspace> = state.workspaces().cloned().collect();

        eprintln!(
            "[rshell] render: {} workspaces, focused={:?}",
            workspaces.len(),
            focused_workspace
        );

        div()
            .size_full()
            .h(px(36.0))
            .text_color(text)
            .flex()
            .items_center()
            .p_4()
            .child(self.render_workspaces(cx, &workspaces, focused_workspace))
            .child(div().flex_1().flex().items_center().child(title))
            .child(self.render_status(cx))
            .child(self.render_overview(cx))
    }
}

impl TopBarView {
    fn render_workspaces(
        &mut self,
        cx: &mut gpui_kit::Context<Self>,
        workspaces: &[crate::domain::Workspace],
        focused: Option<WorkspaceId>,
    ) -> Div {
        let mut container = div().flex().gap_2();
        for ws in workspaces {
            let id = ws.id();
            let is_focused = focused == Some(id);

            let label = ws
                .name()
                .map(|s| s.to_owned())
                .unwrap_or_else(|| ws.number().to_string());
            container = container.child(self.render_workspace_button(cx, id, label, is_focused));
        }
        container
    }

    /// Render one workspace strip button. Clicking focuses the workspace.
    fn render_workspace_button(
        &mut self,
        cx: &mut gpui_kit::Context<Self>,
        id: WorkspaceId,
        label: String,
        focused: bool,
    ) -> Div {
        let kind = if focused {
            MaterialType::Paper
        } else {
            MaterialType::Ambient
        };
        let state = if focused {
            UiState::Focused
        } else {
            UiState::Resting
        };
        let (bg, _border, text) = crate::theme::materials::resolve_style(state, kind, &self.tokens);

        let on_click = cx.listener(move |view, _, _, cx| {
            eprintln!("[rshell] workspace {} clicked", id);
            view.sync.coordinator_mut().focus_workspace(id);
            cx.notify();
        });

        let mut b = div()
            .bg(bg)
            .text_color(text)
            .p_2()
            .rounded(px(6.0))
            .flex()
            .items_center()
            .child(label);
        b.interactivity().on_click(on_click);
        b
    }

    fn render_status(&mut self, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        let overview_label = if self.overview_visible {
            "Overview ▾"
        } else {
            "Overview ▸"
        };
        let on_overview_toggle = cx.listener(|view, _, _, cx| {
            eprintln!(
                "[rshell] overview toggle clicked, was_visible={}",
                view.overview_visible
            );
            view.overview_visible = !view.overview_visible;
            if view.overview_visible {
                view.overview_coordinator.show_confirmed();
            } else {
                view.overview_coordinator.hide_confirmed();
            }
            eprintln!("[rshell] overview now visible={}", view.overview_visible);
            cx.notify();
        });
        let mut overview_btn = div()
            .bg(crate::theme::materials::resolve_style(
                UiState::Resting,
                MaterialType::Paper,
                &self.tokens,
            )
            .0)
            .text_color(
                crate::theme::materials::resolve_style(
                    UiState::Resting,
                    MaterialType::Paper,
                    &self.tokens,
                )
                .2,
            )
            .p_1()
            .rounded(px(4.0))
            .flex()
            .items_center()
            .child(overview_label);
        overview_btn.interactivity().on_click(on_overview_toggle);
        div()
            .flex()
            .gap_4()
            .items_center()
            .child(self.time.clone())
            .child(overview_btn)
    }

    /// Render the live overview overlay when open.
    fn render_overview(&mut self, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        if !self.overview_visible {
            return div();
        }

        eprintln!("[rshell] rendering overlay");

        let state = self.overview_coordinator.state();
        let textures: Vec<_> = state.textures().collect();
        let selected = state.selected();

        let bg = gpui_kit::Rgba {
            r: 0.08, g: 0.08, b: 0.10, a: 0.95,
        };
        let text = gpui_kit::Rgba {
            r: 0.95, g: 0.95, b: 1.0, a: 1.0,
        };

        div()
            .absolute()
            .inset_0()
            .bg(bg)
            .text_color(text)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child("Live Overview (press Escape to dismiss)")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_4()
                    .child(format!("textures: {}", textures.len()))
                    .child(format!(
                        "selected: {}",
                        selected.map(|s| s.as_str()).unwrap_or("none")
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child({
                                let mut b = div().child("Prev");
                                b.interactivity().on_click(cx.listener(|view, _, _, _| {
                                    eprintln!("[rshell] overlay prev clicked");
                                    view.overview_coordinator.state_mut().select_next();
                                }));
                                b
                            })
                            .child({
                                let mut b = div().child("Next");
                                b.interactivity().on_click(cx.listener(|view, _, _, _| {
                                    eprintln!("[rshell] overlay next clicked");
                                    view.overview_coordinator.state_mut().select_previous();
                                }));
                                b
                            })
                            .child({
                                let mut b = div().child("Activate");
                                b.interactivity().on_click(cx.listener(|view, _, _, _| {
                                    eprintln!("[rshell] overlay activate clicked");
                                    view.overview_coordinator.state_mut().activate_selected();
                                }));
                                b
                            }),
                    ),
            )
            .child(div().flex().gap_2().child({
                let mut b = div().child("Close");
                b.interactivity().on_click(cx.listener(|view, _, _, cx| {
                    eprintln!("[rshell] overlay close clicked");
                    view.overview_visible = false;
                    view.overview_coordinator.hide_confirmed();
                    cx.notify();
                }));
                b
            }))
    }
}

/// Truncate a title to the maximum length, appending an ellipsis.
fn truncate_title(title: &str) -> String {
    if title.chars().count() <= MAX_TITLE_CHARS {
        title.to_owned()
    } else {
        title.chars().take(MAX_TITLE_CHARS - 1).collect::<String>() + "…"
    }
}

/// The current wall-clock time as HH:MM.
fn current_time() -> String {
    let now = std::time::SystemTime::now();
    let dur = now
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs();
    let minutes = (secs / 60) % 60;
    let hours = (secs / 3600) % 24;
    format!("{hours:02}:{minutes:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_title_keeps_short_titles() {
        assert_eq!(truncate_title("Hello"), "Hello");
    }

    #[test]
    fn truncate_title_ellipsizes_long_titles() {
        let long = "a".repeat(70);
        let out = truncate_title(&long);
        assert_eq!(out.chars().count(), MAX_TITLE_CHARS);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn current_time_is_hh_mm() {
        let time = current_time();
        let parts: Vec<&str> = time.split(':').collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].len(), 2);
        assert_eq!(parts[1].len(), 2);
    }

    #[test]
    fn focus_workspace_sets_active() {
        let _tokens = Tokens::built_in();
        let mut coordinator = Coordinator::new();
        coordinator
            .state_mut()
            .add_output(crate::domain::Output::new(
                crate::domain::OutputIdentity::new("eDP-1"),
            ));
        coordinator
            .state_mut()
            .add_workspace(crate::domain::Workspace::new(
                crate::domain::WorkspaceId::new(1),
                1,
            ));
        assert!(coordinator.focus_workspace(crate::domain::WorkspaceId::new(1)));
        assert_eq!(
            coordinator.state().active_workspace(),
            Some(crate::domain::WorkspaceId::new(1))
        );
        // Unknown workspace is rejected.
        assert!(!coordinator.focus_workspace(crate::domain::WorkspaceId::new(99)));
    }
}
