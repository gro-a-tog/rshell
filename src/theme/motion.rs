//! Motion tokens: the design language's durations, curves, and spring
//! (section 6.2), and the timings rshell's surfaces animate with today.
//!
//! The surface timings are *(new, rshell)*. They keep today's on-screen
//! behaviour; a later change retunes them to the section 6.2 values.

use std::time::Duration;

use crate::theme::color::Opacity;

/// Every motion token.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct Motion {
    /// The duration scale. *(new)* §6.2
    pub durations: Durations,

    /// The crossfade that replaces every study under reduced motion, 120 ms. §6.5
    pub reduced: Duration,

    /// Cubic in-out, `cubic-bezier(0.65, 0, 0.35, 1)`. *(new)* §6.2
    pub ease_in_out: CubicBezier,

    /// Cubic out, `cubic-bezier(0.33, 1, 0.68, 1)`. *(new)* §6.2
    pub ease_out: CubicBezier,

    /// Ease out with overshoot, k = 1.1 for a 4.5% overshoot. *(new)* §6.2
    pub overshoot: Overshoot,

    /// Ease out with overshoot, k = 0.8 for a 2.4% overshoot. *(new)* §6.2
    pub overshoot_soft: Overshoot,

    /// The press-release spring, ω 13 rad/s and damping 5.5 per second. *(new)* §6.2
    pub press_spring: Spring,

    /// Frost popovers emerging from their control. *(new, rshell)*
    pub popover: PopoverMotion,

    /// The workspace strip shown during a window drag. *(new, rshell)*
    pub drag: DragMotion,

    /// The dock's edge reveal. *(new, rshell)*
    pub dock: DockMotion,

    /// The pointer dwell before a tooltip appears, 450 ms. *(new, rshell)*
    pub tooltip_delay: Duration,

    /// A tooltip fading in and rising into place. *(new)* §7
    pub tooltip: TooltipMotion,

    /// The scrolling media title in the bar. *(new, rshell)*
    pub marquee: MarqueeMotion,
}

/// The duration scale, shortest first. *(new)* §6.2
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct Durations {
    /// 90 ms.
    pub micro: Duration,

    /// 160 ms.
    pub small: Duration,

    /// 260 ms.
    pub medium: Duration,

    /// 420 ms.
    pub large: Duration,

    /// 600 ms.
    pub hero: Duration,
}

/// A CSS `cubic-bezier(x1, y1, x2, y2)` timing curve.
///
/// Both x values lie in 0..=1, so the curve is a function of time.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct CubicBezier {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

/// The k of the overshoot curve `s(u) = 1 + (k+1)(u−1)³ + k(u−1)²`. §6.2
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Overshoot(f32);

/// A damped spring in the design language's terms: `q = e^(−damping·t)·cos(omega·t)`.
///
/// `omega` is the angular frequency of the swing in rad/s, zero for a spring
/// that does not swing. `damping` is the decay rate per second.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct Spring {
    pub omega: f32,
    pub damping: f32,
}

/// Frost popovers emerging from their control. *(new, rshell)*
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct PopoverMotion {
    /// The full open, 370 ms. A partial open takes its share.
    pub open: Duration,

    /// The full close, 360 ms, eased with [`Motion::ease_in_out`].
    pub close: Duration,

    /// The seed circle the popover grows from, 24 px. §6.3 study 3
    pub seed: f32,

    /// The bar control's fill as its popover opens, a critically damped spring.
    pub trigger_spring: Spring,

    /// The blob a page inside a popover emerges as: its control's focused
    /// fill at 35%, thinning out as the page settles. *(new, rshell)*
    pub page_blob_opacity: Opacity,

    /// The share of a page's emerge by which its content has faded in, 0.85.
    /// *(new, rshell)*
    pub page_fade_end: f32,
}

/// The workspace strip shown during a window drag. *(new, rshell)*
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct DragMotion {
    /// The strip sliding in from the bar, 180 ms, eased with [`Motion::ease_out`].
    pub slide: Duration,

    /// The longest the dragged window's shrink may spring, 550 ms.
    pub settle: Duration,

    /// The shrink spring at zero elasticity. Elasticity loosens its damping.
    pub spring: Spring,
}

/// The dock's edge reveal. *(new, rshell)*
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct DockMotion {
    /// The pointer dwell on the screen edge before the dock appears, 120 ms.
    pub reveal_delay: Duration,

    /// The time after the pointer leaves before the dock hides, 250 ms.
    pub hide_delay: Duration,

    /// The time the pointer has to reach a revealed dock, 750 ms.
    pub enter_timeout: Duration,
}

/// A tooltip appearing: a fade with a rise, eased with [`Motion::ease_out`].
/// Under reduced motion it crossfades in place for [`Motion::reduced`].
/// *(new)* §7
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct TooltipMotion {
    /// The fade in, 90 ms, the micro duration.
    pub fade: Duration,

    /// How far the tooltip rises into place while it fades in, 4 px.
    pub rise: f32,
}

/// The scrolling media title in the bar. *(new, rshell)*
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct MarqueeMotion {
    /// The pause at each end, 1500 ms.
    pub pause: Duration,

    /// The scroll speed, 36 px per second.
    pub speed: f32,
}

// region:    --- Motion

impl Default for Motion {
    /// The built-in Meniscus motion tokens.
    fn default() -> Self {
        Self {
            durations: Durations {
                micro: Duration::from_millis(90),
                small: Duration::from_millis(160),
                medium: Duration::from_millis(260),
                large: Duration::from_millis(420),
                hero: Duration::from_millis(600),
            },
            reduced: Duration::from_millis(120),
            ease_in_out: CubicBezier::EASE_IN_OUT,
            ease_out: CubicBezier::EASE_OUT,
            overshoot: Overshoot(1.1),
            overshoot_soft: Overshoot(0.8),
            press_spring: Spring {
                omega: 13.,
                damping: 5.5,
            },
            popover: PopoverMotion {
                open: Duration::from_millis(370),
                close: Duration::from_millis(360),
                seed: 24.,
                trigger_spring: Spring {
                    omega: 0.,
                    damping: 40.,
                },
                page_blob_opacity: Opacity::from_percent(35),
                page_fade_end: 0.85,
            },
            drag: DragMotion {
                slide: Duration::from_millis(180),
                settle: Duration::from_millis(550),
                spring: Spring {
                    omega: 0.,
                    damping: 22.,
                },
            },
            dock: DockMotion {
                reveal_delay: Duration::from_millis(120),
                hide_delay: Duration::from_millis(250),
                enter_timeout: Duration::from_millis(750),
            },
            tooltip_delay: Duration::from_millis(450),
            tooltip: TooltipMotion {
                fade: Duration::from_millis(90),
                rise: 4.,
            },
            marquee: MarqueeMotion {
                pause: Duration::from_millis(1500),
                speed: 36.,
            },
        }
    }
}

// endregion: --- Motion

// region:    --- CubicBezier

impl CubicBezier {
    const EASE_IN_OUT: Self = Self {
        x1: 0.65,
        y1: 0.,
        x2: 0.35,
        y2: 1.,
    };
    const EASE_OUT: Self = Self {
        x1: 0.33,
        y1: 1.,
        x2: 0.68,
        y2: 1.,
    };

    /// A curve from its four control values. Both x values must lie in 0..=1
    /// and every value must be finite.
    pub fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> crate::Result<Self> {
        if ![x1, y1, x2, y2].iter().all(|value| value.is_finite()) {
            return Err("cubic-bezier values must be finite numbers".into());
        }
        if !(0. ..=1.).contains(&x1) || !(0. ..=1.).contains(&x2) {
            return Err(
                format!("cubic-bezier x values must lie in 0..=1, got {x1} and {x2}").into(),
            );
        }
        Ok(Self { x1, y1, x2, y2 })
    }

    /// The eased progress at linear progress `u` in 0..=1.
    pub fn ease(&self, u: f32) -> f32 {
        let u = u.clamp(0., 1.);
        if u == 0. || u == 1. {
            return u;
        }
        // x(t) rises monotonically because both x values lie in 0..=1, so
        // bisection finds the t whose x is u.
        let (mut low, mut high) = (0_f32, 1_f32);
        for _ in 0..32 {
            let t = (low + high) / 2.;
            if bezier(self.x1, self.x2, t) < u {
                low = t;
            } else {
                high = t;
            }
        }
        bezier(self.y1, self.y2, (low + high) / 2.)
    }
}

// endregion: --- CubicBezier

// region:    --- Overshoot

impl Overshoot {
    /// An overshoot from its k. k must be finite and not negative.
    pub fn new(k: f32) -> crate::Result<Self> {
        if !k.is_finite() || k < 0. {
            return Err(format!("an overshoot k must be a number of at least 0, got {k}").into());
        }
        Ok(Self(k))
    }
}

// endregion: --- Overshoot

// region:    --- Spring

impl Spring {
    /// A spring from its swing and decay. Both must be finite, `omega` at
    /// least 0, and `damping` above 0 so the spring comes to rest.
    pub fn new(omega: f32, damping: f32) -> crate::Result<Self> {
        if !omega.is_finite() || omega < 0. {
            return Err(
                format!("a spring omega must be a number of at least 0, got {omega}").into(),
            );
        }
        if !damping.is_finite() || damping <= 0. {
            return Err(format!("a spring damping must be a number above 0, got {damping}").into());
        }
        Ok(Self { omega, damping })
    }

    /// The stiffness of the equivalent unit-mass spring, `omega² + damping²`.
    pub fn stiffness(&self) -> f32 {
        self.omega * self.omega + self.damping * self.damping
    }

    /// The viscous damping coefficient of the equivalent unit-mass spring.
    pub fn damping_coefficient(&self) -> f32 {
        2. * self.damping
    }
}

// endregion: --- Spring

// region:    --- Support

/// One coordinate of a cubic Bézier from (0, 0) to (1, 1) at parameter `t`.
fn bezier(first: f32, second: f32, t: f32) -> f32 {
    let rest = 1. - t;
    3. * rest * rest * t * first + 3. * rest * t * t * second + t * t * t
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_theme_motion_cubic_bezier_ease_stays_within_one_percent_of_the_cubic_polynomials()
    -> Result<()> {
        // -- Setup & Fixtures
        let motion = Motion::default();
        let in_out = |u: f32| {
            if u < 0.5 {
                4. * u.powi(3)
            } else {
                1. - (-2. * u + 2.).powi(3) / 2.
            }
        };
        let out = |u: f32| 1. - (1. - u).powi(3);

        // -- Exec & Check
        // Section 6.2 names cubic in-out and cubic out by their CSS curves.
        // The curves track the polynomials rshell animated with before.
        for step in 0..=100 {
            let u = step as f32 / 100.;
            assert!((motion.ease_in_out.ease(u) - in_out(u)).abs() < 0.01);
            assert!((motion.ease_out.ease(u) - out(u)).abs() < 0.01);
        }
        assert_eq!(motion.ease_in_out.ease(0.), 0.);
        assert_eq!(motion.ease_in_out.ease(1.), 1.);

        Ok(())
    }

    #[test]
    fn test_theme_motion_cubic_bezier_new_rejects_x_outside_unit_range() -> Result<()> {
        // -- Exec & Check
        assert!(CubicBezier::new(0.33, 1.6, 0.68, 1.).is_ok());
        assert!(CubicBezier::new(1.2, 0., 0.35, 1.).is_err());
        assert!(CubicBezier::new(0.65, 0., -0.1, 1.).is_err());
        assert!(CubicBezier::new(0.65, f32::NAN, 0.35, 1.).is_err());

        Ok(())
    }

    #[test]
    fn test_theme_motion_spring_matches_the_springs_rshell_animated_with() -> Result<()> {
        // -- Setup & Fixtures
        let motion = Motion::default();

        // -- Exec & Check
        // The popover trigger used stiffness 1600 and damping 80, and the drag
        // shrink stiffness 484 and damping 44, both at unit mass.
        assert_eq!(motion.popover.trigger_spring.stiffness(), 1600.);
        assert_eq!(motion.popover.trigger_spring.damping_coefficient(), 80.);
        assert_eq!(motion.drag.spring.stiffness(), 484.);
        assert_eq!(motion.drag.spring.damping_coefficient(), 44.);
        assert_eq!(motion.press_spring.stiffness(), 199.25);

        Ok(())
    }

    #[test]
    fn test_theme_motion_spring_new_rejects_a_spring_that_never_rests() -> Result<()> {
        // -- Exec & Check
        assert!(Spring::new(13., 5.5).is_ok());
        assert!(Spring::new(13., 0.).is_err());
        assert!(Spring::new(-1., 5.5).is_err());

        Ok(())
    }

    #[test]
    fn test_theme_motion_default_durations_follow_the_scale_shortest_first() -> Result<()> {
        // -- Exec
        let durations = Motion::default().durations;

        // -- Check
        let millis = [
            durations.micro,
            durations.small,
            durations.medium,
            durations.large,
            durations.hero,
        ]
        .map(|duration| duration.as_millis());
        assert_eq!(millis, [90, 160, 260, 420, 600]);

        Ok(())
    }
}

// endregion: --- Tests
