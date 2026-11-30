//! Contrast: how opaque a translucent material must be for its text to read.
//!
//! Section 8 of the design language sets the rule: text on a translucent
//! surface reaches 4.5:1 against the *worst* backdrop under it, and where it
//! does not, the surface's tint opacity rises until it does. rshell keeps the
//! designed inks and only ever raises the tint.
//!
//! A translucent fill's composited colour moves steadily from one end of the
//! backdrop range to the other, so the worst backdrop is always one of the
//! two ends. Checking the darkest and the lightest backdrop covers every
//! backdrop in between.

use crate::theme::color::{Color, MIN_TEXT_CONTRAST, Opacity};
use crate::theme::tokens::ControlState;

/// The range of colours that can show through a translucent surface.
/// *(new, rshell)*
///
/// rshell cannot see what a window behind a popover shows, so the default
/// range is the widest one, black to white.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct Backdrop {
    /// The darkest colour behind a surface, `#000000`.
    pub darkest: Color,

    /// The lightest colour behind a surface, `#FFFFFF`.
    pub lightest: Color,
}

/// A translucent material and the text drawn on it.
#[derive(Clone, Copy, Debug)]
pub struct Surface<'a> {
    /// The material's opaque tint.
    pub tint: Color,

    /// Every ink drawn on the material.
    pub inks: &'a [Color],

    /// The interaction states the material is drawn in. A control's fill
    /// changes with its state, and its text must read in each one.
    pub states: &'a [ControlState],

    /// The accent that the hovered and focused fills mix in.
    pub accent: Color,
}

// region:    --- Backdrop

impl Backdrop {
    /// A backdrop of one known colour, such as a solid fallback fill.
    pub const fn solid(color: Color) -> Self {
        Self {
            darkest: color,
            lightest: color,
        }
    }
}

impl Default for Backdrop {
    fn default() -> Self {
        Self {
            darkest: Color::black(),
            lightest: Color::white(),
        }
    }
}

// endregion: --- Backdrop

// region:    --- Surface

impl Surface<'_> {
    /// The least opacity from `floor` up, in whole percent, at which every
    /// ink reads at 4.5:1 over both ends of `backdrop` in every state.
    /// `None` when even full opacity falls short.
    pub fn readable_opacity(&self, floor: Opacity, backdrop: Backdrop) -> Option<Opacity> {
        (floor.percent()..=100)
            .map(Opacity::from_percent)
            .find(|opacity| self.worst_ratio(*opacity, backdrop) >= MIN_TEXT_CONTRAST)
    }

    /// The lowest contrast any ink reaches at `opacity`, over either end of
    /// `backdrop`, in any state.
    pub fn worst_ratio(&self, opacity: Opacity, backdrop: Backdrop) -> f64 {
        let fill = self.tint.with_opacity(opacity);
        let mut worst = f64::INFINITY;
        for state in self.states {
            let fill = state.fill(fill, self.accent);
            for behind in [backdrop.darkest, backdrop.lightest] {
                let shown = fill.over(behind);
                for ink in self.inks {
                    worst = worst.min(ink.contrast_ratio(shown));
                }
            }
        }
        worst
    }
}

// endregion: --- Surface

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_theme_contrast_readable_opacity_raises_glass_until_both_glass_inks_read() -> Result<()>
    {
        // -- Setup & Fixtures
        let glass = surface(&GLASS_INKS, &[ControlState::Resting]);

        // -- Exec
        let opacity = glass
            .readable_opacity(Opacity::from_percent(52), Backdrop::default())
            .ok_or("Should find a readable opacity")?;

        // -- Check
        // #6E7274 needs the #FAFAF9 tint at 99% to read over black.
        assert_eq!(opacity.percent(), 99);
        assert!(glass.worst_ratio(opacity, Backdrop::default()) >= MIN_TEXT_CONTRAST);
        let below = Opacity::from_percent(opacity.percent() - 1);
        assert!(glass.worst_ratio(below, Backdrop::default()) < MIN_TEXT_CONTRAST);

        Ok(())
    }

    #[test]
    fn test_theme_contrast_readable_opacity_never_goes_below_the_floor() -> Result<()> {
        // -- Setup & Fixtures
        let ink = [Color::from_rgb(0x2E, 0x34, 0x36)];
        let frost = surface(&ink, &[ControlState::Resting]);

        // -- Exec
        let auto = frost.readable_opacity(Opacity::from_percent(0), Backdrop::default());
        let floored = frost.readable_opacity(Opacity::from_percent(80), Backdrop::default());

        // -- Check
        // #2E3436 reads on #FAFAF9 from 62%, so a floor above that holds.
        assert_eq!(auto.map(Opacity::percent), Some(62));
        assert_eq!(floored.map(Opacity::percent), Some(80));

        Ok(())
    }

    #[test]
    fn test_theme_contrast_readable_opacity_checks_every_control_state() -> Result<()> {
        // -- Setup & Fixtures
        let ink = [Color::from_rgb(0x4B, 0x50, 0x52)];
        let resting = surface(&ink, &[ControlState::Resting]);
        let control = surface(&ink, &ControlState::ENABLED);

        // -- Exec
        let resting = resting.readable_opacity(Opacity::from_percent(0), Backdrop::default());
        let control = control.readable_opacity(Opacity::from_percent(0), Backdrop::default());

        // -- Check
        // Pressing darkens the fill, so a control needs more tint than a
        // surface with the same ink.
        let (resting, control) = (
            resting.ok_or("Should read at rest")?,
            control.ok_or("Should read in every state")?,
        );
        assert!(control > resting);

        Ok(())
    }

    #[test]
    fn test_theme_contrast_readable_opacity_light_ink_is_checked_against_white() -> Result<()> {
        // -- Setup & Fixtures
        // Dark frost carries white text, so the lightest backdrop is its worst.
        let inks = [Color::white()];
        let dark = Surface {
            tint: Color::from_rgb(0x2E, 0x34, 0x36),
            ..surface(&inks, &[ControlState::Resting])
        };

        // -- Exec
        let opacity = dark
            .readable_opacity(Opacity::from_percent(0), Backdrop::default())
            .ok_or("Should find a readable opacity")?;

        // -- Check
        let over_black = Backdrop::solid(Color::black());
        assert!(dark.worst_ratio(Opacity::from_percent(0), over_black) >= MIN_TEXT_CONTRAST);
        assert!(opacity.percent() > 50);

        Ok(())
    }

    #[test]
    fn test_theme_contrast_readable_opacity_ink_that_fails_on_the_solid_tint_is_none() -> Result<()>
    {
        // -- Setup & Fixtures
        // #6E7274 reads at only 4.18:1 on the solid utility tint #ECEEF2.
        let inks = [Color::from_rgb(0x6E, 0x72, 0x74)];
        let utility = Surface {
            tint: Color::from_rgb(0xEC, 0xEE, 0xF2),
            ..surface(&inks, &[ControlState::Resting])
        };

        // -- Exec & Check
        assert_eq!(
            utility.readable_opacity(Opacity::from_percent(0), Backdrop::default()),
            None
        );

        Ok(())
    }

    #[test]
    fn test_theme_contrast_readable_opacity_over_a_solid_fill_lifts_it_with_the_tint() -> Result<()>
    {
        // -- Setup & Fixtures
        // The solid glass fallback #ECEEF2 reads #6E7274 at 4.18:1, so the
        // #FAFAF9 glass tint is laid over it until the ink reads.
        let glass = surface(&GLASS_INKS, &[ControlState::Resting]);
        let fallback = Backdrop::solid(Color::from_rgb(0xEC, 0xEE, 0xF2));

        // -- Exec
        let opacity = glass
            .readable_opacity(Opacity::from_percent(0), fallback)
            .ok_or("Should lift the fallback")?;

        // -- Check
        assert!(opacity.percent() > 0 && opacity.percent() < 100);
        let fill = glass.tint.with_opacity(opacity).over(fallback.darkest);
        assert!(Color::from_rgb(0x6E, 0x72, 0x74).contrast_ratio(fill) >= MIN_TEXT_CONTRAST);

        Ok(())
    }

    // -- Test Support

    /// The two inks the design language puts on glass.
    const GLASS_INKS: [Color; 2] = [
        Color::from_rgb(0x4B, 0x50, 0x52),
        Color::from_rgb(0x6E, 0x72, 0x74),
    ];

    /// The glass tint carrying `inks` in `states`.
    fn surface<'a>(inks: &'a [Color], states: &'a [ControlState]) -> Surface<'a> {
        Surface {
            tint: Color::from_rgb(0xFA, 0xFA, 0xF9),
            inks,
            states,
            accent: Color::from_rgb(0x35, 0x84, 0xE4),
        }
    }
}

// endregion: --- Tests
