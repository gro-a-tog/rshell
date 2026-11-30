//! The overview panel.

use gpui_kit::{
    Context, Entity, FocusHandle, IntoElement, Render, Subscription, Window, div, img, prelude::*,
    px,
};

use crate::domain::WindowId;
use crate::theme::{ControlState, Tokens, controls, materials};
use crate::ui::emerge;
use crate::ui::shell::{OVERVIEW_NAMESPACE, ShellApp};

/// The overview panel surface.
///
/// A workspace navigator with an optional preview of the previously focused window.
pub struct OverviewPanel {
    pub(in crate::ui) shell: Entity<ShellApp>,
    pub(in crate::ui) focus_handle: FocusHandle,

    /// Where the list is scrolled to. The list brings the control that
    /// takes the keyboard into view.
    pub(in crate::ui) scroll: gpui_kit::ScrollHandle,
    pub(in crate::ui) frame: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    pub(in crate::ui) motion: emerge::Emerge,
    pub(in crate::ui) preview: Option<WindowId>,
    pub(in crate::ui) preview_status: String,
    pub(in crate::ui) _subscription: Subscription,
}

impl emerge::EmergeView for OverviewPanel {
    fn motion(&mut self) -> &mut emerge::Emerge {
        &mut self.motion
    }
}

impl OverviewPanel {
    fn content(&self, tokens: &Tokens, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let shell = self.shell.read(cx);
        let state = shell.state();
        // The list clips its rows, so it keeps a focus ring's room around
        // them. Its place in the panel stays where it was.
        let room = px(controls::focus_room(
            controls::FocusShape::Rectangle,
            tokens,
        ));
        let list = div()
            .id("overview-workspaces")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .pl(room)
            .py(room)
            .pr_2();
        let mut list = controls::reveal_focus(list, &self.scroll);
        for workspace in state.workspaces() {
            let id = workspace.id();
            let label = workspace
                .name()
                .map(str::to_owned)
                .unwrap_or_else(|| workspace.number().to_string());
            let active = state.active_workspace() == Some(id);
            let handle = self.shell.clone();
            let mut group = div().flex().flex_col().gap_1().child(
                materials::control(
                    ("overview-workspace", id.value()),
                    tokens,
                    if active {
                        ControlState::Selected
                    } else {
                        ControlState::Resting
                    },
                )
                .aria_selected(active)
                .aria_label(format!("Workspace {label}"))
                .w_full()
                .child(format!("Workspace {label}"))
                .on_click(move |_, window, cx| {
                    let popup = window.window_handle();
                    let handle = handle.clone();
                    cx.defer(move |cx| {
                        handle.update(cx, |shell, cx| {
                            if shell.request_workspace(id) {
                                shell.retract_popup(popup, cx);
                            }
                        });
                    });
                }),
            );
            for window in state
                .windows()
                .filter(|window| window.workspace() == Some(id))
            {
                let id = window.id().clone();
                let handle = self.shell.clone();
                let app_name = window
                    .app_id()
                    .map(|class| shell.app_catalog().display_name_for_class(class));
                let title = if window.title().is_empty() {
                    app_name.as_deref().unwrap_or("Untitled window").to_owned()
                } else {
                    window.title().to_owned()
                };
                group = group.child(
                    materials::control(
                        format!("overview-window-{}", id.as_str()),
                        tokens,
                        ControlState::Resting,
                    )
                    .aria_label(title.clone())
                    .w_full()
                    .text_sm()
                    .child(div().min_w(px(0.)).truncate().child(title))
                    .on_click(move |_, window, cx| {
                        let popup = window.window_handle();
                        let handle = handle.clone();
                        let id = id.clone();
                        cx.defer(move |cx| {
                            handle.update(cx, |shell, cx| {
                                if shell.request_window(id) {
                                    shell.retract_popup(popup, cx);
                                }
                            });
                        });
                    }),
                );
            }
            list = list.child(group);
        }
        if state.workspace_count() == 0 {
            list = list.child(div().text_color(secondary).child("No workspaces available"));
        }
        let preview_title = self
            .preview
            .as_ref()
            .and_then(|id| state.window(id))
            .map(|window| window.title().to_owned())
            .unwrap_or_else(|| "Window preview".into());
        let handle = self.shell.clone();
        let preview_id = self.preview.clone();
        let panel_focus = self.focus_handle.clone();
        let preview = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .truncate()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(preview_title),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_some(self.frame.clone(), |pane, frame| {
                        pane.child(
                            img(gpui_kit::ImageSource::Render(frame))
                                .size_full()
                                .object_fit(gpui_kit::ObjectFit::Contain),
                        )
                    })
                    .when(self.frame.is_none(), |pane| {
                        pane.child(
                            div()
                                .text_sm()
                                .text_color(secondary)
                                .child(self.preview_status.clone()),
                        )
                    }),
            );
        div()
            .size_full()
            .text_color(ink)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .track_focus(&self.focus_handle)
            .on_key_down(move |event: &gpui_kit::KeyDownEvent, window, cx| {
                let popup = window.window_handle();
                let handle = handle.clone();
                match event.keystroke.key.as_str() {
                    "escape" => cx.defer(move |cx| {
                        handle.update(cx, |shell, cx| shell.retract_popup(popup, cx))
                    }),
                    // Tab reaches every workspace and window, as it does in
                    // the system menu.
                    "tab" => {
                        if event.keystroke.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                    }
                    // Enter on a control is that control's own activation.
                    // With no control focused it goes to the previewed window.
                    "enter" if panel_focus.is_focused(window) => {
                        if let Some(id) = preview_id.clone() {
                            cx.defer(move |cx| {
                                handle.update(cx, |shell, cx| {
                                    if shell.request_window(id) {
                                        shell.retract_popup(popup, cx);
                                    }
                                })
                            });
                        }
                    }
                    _ => {}
                }
            })
            .child(
                div()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Overview"),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .w(px(216.) + room)
                            .min_h(px(0.))
                            .ml(-room)
                            .my(-room)
                            .child(list),
                    )
                    .child(preview),
            )
    }
}

impl Render for OverviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self
            .shell
            .read(cx)
            .surface_tokens(OVERVIEW_NAMESPACE, None, window);
        self.motion.finish_popup(&self.shell, window, &tokens, cx);
        let content = div()
            .size_full()
            .font(materials::ui_font(cx))
            .child(self.content(&tokens, cx));
        self.motion.panel(window, &tokens, content)
    }
}
