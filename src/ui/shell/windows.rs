//! Child windows that open after the current shell update has ended.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{AnyWindowHandle, App, Context, Entity, Render, Window, WindowOptions, layer_shell};
use log::error;

use crate::ui::shell::ShellApp;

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
