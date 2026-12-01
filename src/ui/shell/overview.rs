//! The overview panel's window and the capture behind its preview.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    Bounds, Context, WindowBackgroundAppearance, WindowBounds, WindowOptions, prelude::*, px, size,
};

use crate::capture::{CaptureController, CaptureOptions, CaptureStatus, frame_to_render_image};
use crate::domain::WindowId;
use crate::ui::osd::{Mishap, mishap};
use crate::ui::overview::OverviewPanel;
use crate::ui::shell::{DeferredWindowRequest, OVERVIEW_NAMESPACE, ShellApp, defer_window_open};

impl ShellApp {
    /// Whether the overview panel is currently visible.
    pub fn overview_visible(&self) -> bool {
        self.overview.is_visible()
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
        let (controller, frames, statuses) = CaptureController::start(
            CaptureOptions {
                target_address: Some(address),
                ..Default::default()
            },
            self.display_socket.clone(),
        )?;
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
}
