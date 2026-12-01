//! Clipboard history: its worker, its panel, and its entries.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{Bounds, Context, Entity, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::ui::clipboard::{ClipboardHistoryView, ClipboardHistoryWindow};
use crate::ui::emerge;
use crate::ui::osd::{Mishap, mishap};
use crate::ui::shell::{CLIPBOARD_NAMESPACE, DeferredWindowRequest, ShellApp, defer_window_open};

impl ShellApp {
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
    pub(super) fn start_clipboard_worker(&mut self) {
        if self.clipboard_worker.is_some() {
            return;
        }
        match crate::services::clipboard_worker::ClipboardWorker::spawn(self.display_socket.clone())
        {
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
    pub(super) fn stop_clipboard_worker(&mut self, cx: &mut Context<Self>) {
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

    pub(in crate::ui) fn retract_clipboard_history(&mut self, cx: &mut Context<Self>) {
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
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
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
}
