//! Top bar view.
//!
//! Renders the shell's top bar: workspace strip (left), bounded active-window
//! title (center), clock and status cluster (right). Built on plain Rust state
//! (S03 domain) and theme tokens (S05). The view owns no persistent state
//! besides the current time; everything else is derived from [`ShellState`]
//! passed in at render time.
//!
//! Status surfaces do not seize keyboard focus by default, per the S06
//! contract (this view does not implement [`Focusable`]). Panels (S08) own
//! focus when open and restore it on dismissal.

use gpui_kit::{Div, IntoElement, div, prelude::*, px};

use crate::domain::{ShellState, WorkspaceId};
use crate::theme::{ControlState, MaterialType, Tokens};

/// Maximum active-window title length before truncation.
const MAX_TITLE_CHARS: usize = 60;

/// The top bar surface.
pub struct TopBarView {
    tokens: Tokens,
    time: String,
    on_workspace_click: Option<Box<dyn Fn(WorkspaceId) + Send + Sync>>,
}

impl TopBarView {
    pub fn new(
        tokens: Tokens,
        on_workspace_click: Option<Box<dyn Fn(WorkspaceId) + Send + Sync>>,
    ) -> Self {
        Self {
            tokens,
            time: current_time(),
            on_workspace_click,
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

    /// Dispatch a workspace click to the registered callback.
    pub fn on_workspace_click(&mut self, id: WorkspaceId) {
        if let Some(callback) = &self.on_workspace_click {
            callback(id);
        }
    }

    /// Render the bar from the current confirmed shell state.
    pub fn render_bar(
        &mut self,
        _window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
        state: &ShellState,
    ) -> impl IntoElement {
        let tokens = &self.tokens;
        let (_bg, _border, text) = crate::theme::materials::resolve_style(
            ControlState::Resting,
            MaterialType::Ambient,
            tokens,
        );

        let active_window = state.focused_window().and_then(|id| state.window(id));
        let title = active_window
            .map(|w| truncate_title(w.title()))
            .unwrap_or_else(|| "No active window".to_owned());

        let focused_workspace = active_window
            .and_then(|w| w.workspace())
            .or_else(|| state.active_workspace());

        let workspaces: Vec<crate::domain::Workspace> = state.workspaces().cloned().collect();

        div()
            .size_full()
            .h(px(36.0))
            .text_color(text)
            .flex()
            .items_center()
            .p_4()
            .child(self.render_workspaces(cx, &workspaces, focused_workspace))
            .child(div().flex_1().flex().items_center().child(title))
            .child(self.render_status())
    }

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

    /// Render one workspace strip button.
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
            ControlState::Focused
        } else {
            ControlState::Resting
        };
        let (bg, _border, text) = crate::theme::materials::resolve_style(state, kind, &self.tokens);
        let on_click = cx.listener(move |view, _, _, _| {
            view.on_workspace_click(id);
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

    fn render_status(&self) -> impl IntoElement {
        div().flex().gap_4().items_center().child(self.time.clone())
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

impl gpui_kit::Render for TopBarView {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        _cx: &mut gpui_kit::Context<Self>,
    ) -> impl IntoElement {
        div().size_full()
    }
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
    fn workspace_styles_resolve() {
        let tokens = Tokens::built_in();
        let (_bg, _border, _text) = crate::theme::materials::resolve_style(
            ControlState::Focused,
            MaterialType::Paper,
            &tokens,
        );
        let _ = tokens;
    }
}
