//! The launcher's window, its catalog, and starting an application.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{Bounds, Context, Entity, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::ui::emerge;
use crate::ui::launcher::LauncherView;
use crate::ui::osd::{Mishap, mishap};
use crate::ui::shell::{DeferredWindowRequest, LAUNCHER_NAMESPACE, ShellApp, defer_window_open};

impl ShellApp {
    /// The desktop entries that the shell can launch.
    pub fn app_catalog(&self) -> &crate::services::app_launcher::AppCatalog {
        &self.app_catalog
    }

    /// Start one desktop entry through the launcher worker.
    pub(in crate::ui) fn launch_desktop_entry(&mut self, id: String, from_picker: bool) {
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

    pub(super) fn toggle_launcher_with_reply(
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

    pub(in crate::ui) fn retract_launcher(&mut self, toggle: bool, cx: &mut Context<Self>) {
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
}
