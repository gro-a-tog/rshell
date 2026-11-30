//! The Diagnostics page of the system menu.

use std::time::Duration;

use gpui_kit::{Context, Entity, IntoElement, Render, Window, div, prelude::*, px};

use crate::theme::{ControlState, MaterialType, materials};
use crate::ui::shell::ShellApp;
use crate::ui::system_menu;

/// Runtime information displayed inside the system menu.
pub(in crate::ui) struct DiagnosticsView {
    shell: Entity<ShellApp>,
}

impl DiagnosticsView {
    pub(in crate::ui) fn new(shell: Entity<ShellApp>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self { shell }
    }
}

impl Render for DiagnosticsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self
            .shell
            .read(cx)
            .surface_tokens(system_menu::NAMESPACE, None, window);
        let (_, ink, secondary) = materials::frost_palette(&tokens);
        let elasticity = self.shell.read(cx).drag_elasticity;
        let elasticity_button = |id, text, delta: i8| {
            materials::control(id, &tokens, ControlState::Resting)
                .aria_label(if delta < 0 {
                    "Decrease drag elasticity"
                } else {
                    "Increase drag elasticity"
                })
                .child(text)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.shell.update(cx, |shell, cx| {
                        shell.drag_elasticity =
                            shell.drag_elasticity.saturating_add_signed(delta).min(100);
                        cx.notify();
                    });
                    cx.notify();
                }))
        };
        let drag_motion = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().child("Window shrink elasticity"))
            .child(elasticity_button("drag-elasticity-down", "−", -10))
            .child(
                div()
                    .min_w(px(32.))
                    .text_center()
                    .child(format!("{elasticity}%")),
            )
            .child(elasticity_button("drag-elasticity-up", "+", 10));
        let report = self.shell.read(cx).diagnostics_report();
        let accent = materials::to_rgba(tokens.accent_ink);
        let row = || {
            div()
                .flex()
                .px_2()
                .py_1()
                .rounded(px(tokens.inset_radius()))
                .bg(
                    materials::resolve_style(ControlState::Resting, MaterialType::Utility, &tokens)
                        .0,
                )
        };

        let status_row = |name: String, color, status: &'static str, detail: String| {
            row()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_color(ink).text_size(px(12.)).child(name))
                        .child(
                            div()
                                .text_color(color)
                                .text_size(px(11.))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(status),
                        ),
                )
                .child(div().text_color(secondary).text_size(px(11.)).child(detail))
        };

        let connection_color = match report.connection.availability {
            crate::services::diagnostics::Availability::Ready => ink,
            crate::services::diagnostics::Availability::Degraded
            | crate::services::diagnostics::Availability::Unavailable => accent,
            crate::services::diagnostics::Availability::Pending
            | crate::services::diagnostics::Availability::Disabled => secondary,
        };

        let mut outputs = div().flex().flex_col().gap_1();
        if report.outputs.is_empty() {
            outputs = outputs.child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child("No confirmed outputs"),
            );
        } else {
            for output in &report.outputs {
                let mut flags = Vec::new();
                if output.focused {
                    flags.push("focused");
                }
                if output.carries_bar {
                    flags.push("bar");
                }
                if output.stale {
                    flags.push("stale");
                }
                let mut detail = output
                    .logical_width
                    .map(|width| format!("{width} logical px"))
                    .unwrap_or_else(|| "logical width pending".to_owned());
                if !flags.is_empty() {
                    detail.push_str(" · ");
                    detail.push_str(&flags.join(", "));
                }
                outputs = outputs.child(
                    row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_color(ink)
                                .text_size(px(12.0))
                                .child(output.name.clone()),
                        )
                        .child(
                            div()
                                .text_color(secondary)
                                .text_size(px(11.0))
                                .child(detail),
                        ),
                );
            }
        }

        let mut features = div().flex().flex_col().gap_1();
        for feature in &report.features {
            let status_color = match feature.availability {
                crate::services::diagnostics::Availability::Ready => ink,
                crate::services::diagnostics::Availability::Degraded
                | crate::services::diagnostics::Availability::Unavailable => accent,
                crate::services::diagnostics::Availability::Pending
                | crate::services::diagnostics::Availability::Disabled => secondary,
            };
            features = features.child(status_row(
                feature.name.clone(),
                status_color,
                feature.availability.label(),
                feature.detail.clone(),
            ));
        }

        let mut failures = div().flex().flex_col().gap_1();
        if report.failures.is_empty() {
            failures = failures.child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child("No failed actions recorded"),
            );
        } else {
            for failure in &report.failures {
                failures = failures.child(
                    row()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_color(ink)
                                .text_size(px(12.0))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(failure.action.clone()),
                        )
                        .child(
                            div()
                                .text_color(accent)
                                .text_size(px(11.0))
                                .child(failure.message.to_string()),
                        ),
                );
            }
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(status_row(
                "Compositor connection".into(),
                connection_color,
                report.connection.availability.label(),
                report.connection.detail,
            ))
            .child(
                div()
                    .id("diagnostics-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(drag_motion)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(secondary)
                                    .text_size(px(13.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("Outputs"),
                            )
                            .child(outputs),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(secondary)
                                    .text_size(px(13.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("Features"),
                            )
                            .child(features),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_color(secondary)
                                    .text_size(px(13.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("Recent failed actions"),
                            )
                            .child(failures),
                    ),
            )
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(11.0))
                    .child("The report refreshes from confirmed runtime state"),
            )
    }
}
