//! Clipboard history: the page, and the panel that shows it on its own.

use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, Render, Role, Subscription, Window,
    div, prelude::*, px,
};

use crate::theme::{ControlState, MaterialType, controls, materials};
use crate::ui::emerge;
use crate::ui::launcher::{RowFocus, next_selection_index};
use crate::ui::shell::{CLIPBOARD_NAMESPACE, ShellApp};

/// Clipboard history in a frost panel of its own, opened from the bar.
///
/// It shows a `ClipboardHistoryView` under a title, and Escape retracts it.
pub struct ClipboardHistoryWindow {
    shell: Entity<ShellApp>,
    pub(in crate::ui) motion: emerge::Emerge,
    page: Entity<ClipboardHistoryView>,
}

impl ClipboardHistoryWindow {
    pub(in crate::ui) fn new(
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
        self.rows.resize(len, &self.focus_handle, window, cx);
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
        self.rows
            .resize(entries.len(), &self.focus_handle, window, cx);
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
                .child(div().min_w(px(0.)).truncate().child(preview.clone()));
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
                    .child(format!(
                        "{} • {}",
                        entry_count(entries.len()),
                        status.label()
                    )),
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

// region:    --- Support

/// How many entries the history holds, in words: "1 entry", "3 entries".
pub(in crate::ui) fn entry_count(count: usize) -> String {
    if count == 1 {
        "1 entry".to_owned()
    } else {
        format!("{count} entries")
    }
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_ui_clipboard_entry_count_one_entry_is_singular() -> Result<()> {
        // -- Exec & Check
        assert_eq!(entry_count(0), "0 entries");
        assert_eq!(entry_count(1), "1 entry");
        assert_eq!(entry_count(2), "2 entries");

        Ok(())
    }

    #[test]
    fn test_ui_clipboard_clipboard_key_from_key_normalizes() -> Result<()> {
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
