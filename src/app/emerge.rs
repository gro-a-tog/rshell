//! Meniscus Emerge for frost panels.

use gpui_kit::{
    AnyElement, IntoElement, PathBuilder, Pixels, Point, Window, canvas, div, point, prelude::*, px,
};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use crate::theme::{MaterialType, Tokens, materials};

const OPEN_MS: f32 = 330.;
const CLOSE_MS: f32 = 220.;
const REDUCED_MS: f32 = 120.;
const SEED: f32 = 24.;

/// Project a top-bar click into the new surface's local coordinates.
pub(super) fn trigger_origin(
    event: &gpui_kit::ClickEvent,
    bar: &Window,
    panel_width: f32,
    right_aligned: bool,
) -> Point<Pixels> {
    let display_width = f32::from(bar.viewport_size().width);
    let panel_width = panel_width.min((display_width - 24.).max(1.));
    let left = if right_aligned {
        display_width - 12. - panel_width
    } else {
        (display_width - panel_width) / 2.
    };
    point(event.position().x - px(left), px(12.))
}

pub(super) struct Emerge {
    origin: Option<Point<Pixels>>,
    started: Rc<Cell<Option<Instant>>>,
    armed: bool,
    from: f32,
    target: f32,
    close_ready: bool,
}

impl Emerge {
    pub fn new(origin: Option<Point<Pixels>>) -> Self {
        Self {
            origin,
            started: Rc::default(),
            armed: false,
            from: 0.,
            target: 1.,
            close_ready: false,
        }
    }

    pub fn retract(&mut self, reduced: bool) {
        self.redirect(0., reduced);
    }

    pub fn toggle_retraction(&mut self, reduced: bool) {
        self.redirect(1. - self.target, reduced);
    }

    fn redirect(&mut self, target: f32, reduced: bool) {
        if self.target == target {
            return;
        }
        let now = Instant::now();
        self.from = self.progress(now, reduced);
        self.target = target;
        self.started.set(Some(now));
        self.close_ready = false;
    }

    fn progress(&self, now: Instant, reduced: bool) -> f32 {
        let Some(start) = self.started.get() else {
            return self.from;
        };
        let distance = (self.target - self.from).abs();
        let millis = if reduced {
            REDUCED_MS
        } else if self.target > 0. {
            OPEN_MS
        } else {
            CLOSE_MS
        };
        let duration = Duration::from_secs_f32((millis * distance / 1000.).max(0.001));
        let u = (now.duration_since(start).as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
        let u = if self.target == 0. && !reduced {
            smooth(u)
        } else {
            u
        };
        if u == 1. {
            self.target
        } else {
            lerp(self.from, self.target, u)
        }
    }

    pub fn take_finished_retraction(&mut self, reduced: bool) -> bool {
        if self.target == 0. && !self.close_ready && self.progress(Instant::now(), reduced) == 0. {
            self.close_ready = true;
            true
        } else {
            false
        }
    }

    pub fn panel(
        &mut self,
        window: &mut Window,
        tokens: &Tokens,
        content: impl IntoElement,
    ) -> AnyElement {
        if !self.armed {
            self.armed = true;
            let started = self.started.clone();
            window.on_next_frame(move |window, _| {
                if started.get().is_none() {
                    started.set(Some(Instant::now()));
                }
                window.refresh();
            });
        }

        let reduced = tokens.preferences.reduced_motion;
        let progress = self.progress(Instant::now(), reduced);
        // Wayland blur covers the whole surface. Enable it after the shape
        // settles so the final rectangular backdrop does not appear early.
        window.set_background_appearance(if progress == 1. {
            materials::glass_window_background(tokens)
        } else {
            gpui_kit::WindowBackgroundAppearance::Transparent
        });
        if progress != self.target {
            window.request_animation_frame();
        }
        if progress == 1. {
            return content.into_any_element();
        }
        if reduced {
            return div()
                .size_full()
                .opacity(progress)
                .child(content)
                .into_any_element();
        }

        let size = window.viewport_size();
        let wide = f32::from(size.width);
        let tall = f32::from(size.height);
        let (base, _, _) = materials::frost_palette(tokens);
        let origin = self.origin.unwrap_or(point(size.width / 2., px(8.)));
        let x = f32::from(origin.x).clamp(SEED / 2., (wide - SEED / 2.).max(SEED / 2.));
        let y = f32::from(origin.y).clamp(4., tall.max(4.));
        let u = (progress / 0.72).clamp(0., 1.);
        let growth = overshoot(u);
        let content_alpha = smooth(((progress - 0.60) / 0.40).clamp(0., 1.));
        let shell_alpha = 1. - content_alpha;
        // The last part of the growth settles into the real panel without
        // scaling its input hitboxes or text.
        let width = lerp(SEED.min(wide), wide, growth).min(wide);
        let left = (lerp(x, wide / 2., growth) - width / 2.).clamp(0., wide - width);
        // Keep the neck reachable from a bell inside the panel as well as
        // from a trigger above its top edge.
        let rise = (std::f32::consts::PI * u).sin() * (22. + y * 0.65);
        let top = (lerp(y - SEED / 2., 0., growth) + rise).clamp(0., tall);
        let height = lerp(SEED.min(tall), tall, growth).min(tall - top);
        let radius = lerp(
            SEED / 2.,
            materials::radius(MaterialType::Frost, tokens),
            smooth(u),
        );
        let neck = !tokens.preferences.power_saver && top > y + 2. && u > 0. && u < 0.84;

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .when(neck, |root| {
                root.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let center = x.clamp(left + 14., (left + width - 14.).max(left + 14.));
                            let at = |x, y| bounds.origin + point(px(x), px(y));
                            let mut path = PathBuilder::fill();
                            path.move_to(at(x - 8., y - 4.));
                            path.cubic_bezier_to(
                                at(center - 14., top + 2.),
                                at(x - 3., y + 6.),
                                at(center - 4., top - 6.),
                            );
                            path.line_to(at(center + 14., top + 2.));
                            path.cubic_bezier_to(
                                at(x + 8., y - 4.),
                                at(center + 4., top - 6.),
                                at(x + 3., y + 6.),
                            );
                            path.close();
                            if let Ok(path) = path.build() {
                                window
                                    .paint_path(path, base.opacity(shell_alpha * (1. - smooth(u))));
                            }
                        },
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                )
            })
            .child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(radius))
                    .bg(base)
                    .border_1()
                    .border_color(materials::bar_edge(tokens))
                    .opacity(shell_alpha),
            )
            .child(div().size_full().opacity(content_alpha).child(content))
            .into_any_element()
    }
}

fn lerp(from: f32, to: f32, u: f32) -> f32 {
    from + (to - from) * u
}

fn smooth(u: f32) -> f32 {
    u * u * (3. - 2. * u)
}

fn overshoot(u: f32) -> f32 {
    let v = u - 1.;
    1. + 2.1 * v.powi(3) + 1.1 * v * v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retraction_keeps_the_current_progress_when_reversed() {
        let mut motion = Emerge::new(None);
        motion
            .started
            .set(Some(Instant::now() - Duration::from_millis(100)));
        let opening = motion.progress(Instant::now(), false);
        motion.retract(false);
        assert!((motion.progress(Instant::now(), false) - opening).abs() < 0.01);
        motion.toggle_retraction(false);
        assert!((motion.progress(Instant::now(), false) - opening).abs() < 0.01);
    }
}
