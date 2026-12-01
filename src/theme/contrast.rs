//! Contrast: how opaque a translucent material must be for its text to read.
//!
//! Section 8 of the design language sets the rule: text on a translucent
//! surface reaches 4.5:1 against the *worst* backdrop under it, and where it
//! does not, the surface's tint opacity rises until it does. rshell raises a
//! tint only until the darkest ink reads on it, and gives lighter text a
//! darker ink where it would not read (section 7.1, see `TextInks` in
//! `tokens`).
//!
//! A [`Backdrop`] bounds every colour behind a surface channel by channel:
//! each of its red, green, and blue lies between `darkest`'s and
//! `lightest`'s. A translucent fill drawn over a colour gets lighter when
//! any channel of that colour does, so the fill over any colour in the range
//! is no darker than over `darkest` and no lighter than over `lightest`. An
//! ink's contrast is lowest at one of those two ends, so checking both
//! covers every colour in between.
//!
//! The range is black to white where rshell cannot know what is behind a
//! surface. Where only the wallpaper is behind it, the range is measured from
//! the wallpaper's own pixels, and [`Backdrop::through`] widens it by what
//! the compositor's blur does to them.

use crate::theme::color::{Color, MIN_TEXT_CONTRAST, Opacity};
use crate::theme::tokens::ControlState;

/// The range of colours that can show through a translucent surface.
/// *(new, rshell)*
///
/// rshell cannot see what a window behind a popover shows, so the default
/// range is the widest one, black to white.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Backdrop {
    /// The least red, green, and blue behind a surface, `#000000`.
    pub darkest: Color,

    /// The greatest red, green, and blue behind a surface, `#FFFFFF`.
    pub lightest: Color,
}

/// What the compositor's blur does to the colours behind a surface besides
/// averaging them. *(new, rshell)*
///
/// Hyprland's dual Kawase blur runs each colour through a contrast curve,
/// boosts its saturation, adds noise, and scales its brightness. Averaging
/// keeps a colour inside the range of the pixels it mixes, and these four do
/// not, so a measured range is widened by them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlurTone {
    /// The exponent of the contrast curve, `decoration:blur:contrast`.
    pub contrast: f32,

    /// The brightness factor, `decoration:blur:brightness`.
    pub brightness: f32,

    /// The most saturation the blur adds, `decoration:blur:vibrancy`.
    pub vibrancy: f32,

    /// The peak-to-peak noise the blur adds, `decoration:blur:noise`.
    pub noise: f32,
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

impl Backdrop {
    /// The smallest range that holds every colour of `self` and of `other`.
    pub fn union(self, other: Backdrop) -> Backdrop {
        let each = |a: Color, b: Color, pick: fn(u8, u8) -> u8| {
            Color::from_rgb(
                pick(a.red, b.red),
                pick(a.green, b.green),
                pick(a.blue, b.blue),
            )
        };
        Backdrop {
            darkest: each(self.darkest, other.darkest, u8::min),
            lightest: each(self.lightest, other.lightest, u8::max),
        }
    }

    /// This range moved toward `target` by `amount`, from 0 (unchanged) to 1
    /// (`target`), for animating between two backdrops.
    pub fn mix(self, target: Backdrop, amount: f32) -> Backdrop {
        Backdrop {
            darkest: self.darkest.mix(target.darkest, amount),
            lightest: self.lightest.mix(target.lightest, amount),
        }
    }

    /// The range of colours the compositor can show behind a surface when
    /// this range is behind it: the colours themselves, and what its blur
    /// makes of them. `None` when `tone` describes no usable blur.
    ///
    /// The blur's steps bound each channel on its own. The contrast curve
    /// rises with its input, so the ends of the range stay its ends.
    /// Averaging stays inside the range. Noise moves a channel by half its
    /// peak-to-peak amount. Brightness above 1 scales the colour before the
    /// blur and below 1 after it.
    ///
    /// The saturation boost keeps a colour's hue and HSL lightness `l` and
    /// adds at most `vibrancy` to its saturation, which moves a channel by
    /// at most `vibrancy / 2 · (1 − |2l − 1|)`: half the vibrancy for a
    /// mid-tone, and almost nothing near black or white. Every colour the
    /// blur handles lies within half the vibrancy of the range, which bounds
    /// its lightness and so the boost.
    pub fn through(self, tone: BlurTone) -> Option<Backdrop> {
        let BlurTone {
            contrast,
            brightness,
            vibrancy,
            noise,
        } = tone;
        let usable = |value: f32| value.is_finite() && value >= 0.;
        if contrast == 0.
            || [contrast, brightness, vibrancy, noise]
                .into_iter()
                .any(|value| !usable(value))
        {
            return None;
        }
        let curved = |color: Color| {
            [color.red, color.green, color.blue].map(|channel| {
                (gain(f32::from(channel) / 255., contrast) * brightness.max(1.)).clamp(0., 1.)
            })
        };
        let (low, high) = (curved(self.darkest), curved(self.lightest));
        // HSL lightness is the mean of a colour's least and greatest channel.
        let lightness = |[red, green, blue]: [f32; 3]| {
            (red.max(green).max(blue) + red.min(green).min(blue)) / 2.
        };
        let (darkest, lightest) = (
            lightness(low) - vibrancy / 2.,
            lightness(high) + vibrancy / 2.,
        );
        let room = |lightness: f32| (1. - (2. * lightness - 1.).abs()).clamp(0., 1.);
        let boost = if darkest <= 0.5 && lightest >= 0.5 {
            1.
        } else {
            room(darkest).max(room(lightest))
        };
        let spread = vibrancy / 2. * boost + noise / 2.;
        let shown = |channel: f32, toward: f32| {
            (channel + toward * spread).clamp(0., 1.) * brightness.min(1.) * 255.
        };
        let [red, green, blue] = low.map(|channel| shown(channel, -1.).floor() as u8);
        let darkest = Color::from_rgb(red, green, blue);
        let [red, green, blue] = high.map(|channel| shown(channel, 1.).ceil() as u8);
        let blurred = Backdrop {
            darkest,
            lightest: Color::from_rgb(red, green, blue),
        };
        Some(self.union(blurred))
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

/// Hyprland's contrast curve for one channel, `gain` in its blur shader:
/// below one half `0.5·(2x)^k`, mirrored above it.
fn gain(value: f32, exponent: f32) -> f32 {
    let value = value.clamp(0., 1.);
    if value < 0.5 {
        0.5 * (2. * value).powf(exponent)
    } else {
        1. - 0.5 * (2. * (1. - value)).powf(exponent)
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
    fn test_theme_contrast_backdrop_through_plain_blur_keeps_the_range() -> Result<()> {
        // -- Setup & Fixtures
        let teal = Backdrop::solid(Color::from_rgb(0x1F, 0x6F, 0x8B));
        let plain = BlurTone {
            contrast: 1.,
            brightness: 1.,
            vibrancy: 0.,
            noise: 0.,
        };

        // -- Exec & Check
        assert_eq!(teal.through(plain), Some(teal));

        Ok(())
    }

    #[test]
    fn test_theme_contrast_backdrop_through_widens_by_each_step_of_the_blur() -> Result<()> {
        // -- Setup & Fixtures
        let grey = Backdrop::solid(Color::from_rgb(64, 64, 64));
        let tone = |contrast, brightness, vibrancy, noise| BlurTone {
            contrast,
            brightness,
            vibrancy,
            noise,
        };
        let through = |tone| grey.through(tone).ok_or("Should bound the blur");

        // -- Exec
        let dimmed = through(tone(1., 0.5, 0., 0.))?;
        let vibrant = through(tone(1., 1., 0.2, 0.))?;
        let noisy = through(tone(1., 1., 0., 0.02))?;
        let curved = through(tone(0.8916, 1., 0., 0.))?;

        // -- Check
        // The colours themselves stay in the range, since rshell cannot see
        // whether the compositor blurs a surface at all.
        assert_eq!(dimmed.darkest, Color::from_rgb(32, 32, 32));
        assert_eq!(dimmed.lightest, grey.lightest);
        // A dark grey of lightness 0.25 may reach 0.35 within the blur,
        // where the boost moves a channel by 0.1 · 0.70 either way.
        assert_eq!(vibrant.darkest, Color::from_rgb(46, 46, 46));
        assert_eq!(vibrant.lightest, Color::from_rgb(82, 82, 82));
        // Near white there is almost no room for more saturation.
        let pale = Backdrop::solid(Color::from_rgb(250, 250, 250));
        let pale = pale
            .through(tone(1., 1., 0.2, 0.))
            .ok_or("Should bound the blur")?;
        assert_eq!(pale.darkest, Color::from_rgb(243, 243, 243));
        assert_eq!(pale.lightest, Color::white());
        // A mid-tone takes the whole boost.
        let middle = Backdrop::solid(Color::from_rgb(128, 128, 128));
        let middle = middle
            .through(tone(1., 1., 0.2, 0.))
            .ok_or("Should bound the blur")?;
        assert_eq!(middle.darkest, Color::from_rgb(102, 102, 102));
        assert_eq!(noisy.darkest, Color::from_rgb(61, 61, 61));
        assert_eq!(noisy.lightest, Color::from_rgb(67, 67, 67));
        // A contrast below 1 lifts dark colours and leaves the dark end.
        assert_eq!(curved.darkest, grey.darkest);
        assert!(curved.lightest.red > 64);

        Ok(())
    }

    #[test]
    fn test_theme_contrast_backdrop_through_unusable_blur_is_none() -> Result<()> {
        // -- Setup & Fixtures
        let tone = BlurTone {
            contrast: f32::NAN,
            brightness: 1.,
            vibrancy: 0.,
            noise: 0.,
        };

        // -- Exec & Check
        assert_eq!(Backdrop::default().through(tone), None);
        assert_eq!(
            Backdrop::default().through(BlurTone {
                contrast: 1.,
                brightness: -1.,
                ..tone
            }),
            None
        );

        Ok(())
    }

    #[test]
    fn test_theme_contrast_backdrop_union_and_mix_work_channel_by_channel() -> Result<()> {
        // -- Setup & Fixtures
        let warm = Backdrop {
            darkest: Color::from_rgb(200, 100, 20),
            lightest: Color::from_rgb(240, 180, 60),
        };
        let cool = Backdrop {
            darkest: Color::from_rgb(20, 120, 180),
            lightest: Color::from_rgb(60, 160, 250),
        };

        // -- Exec
        let both = warm.union(cool);
        let halfway = Backdrop::default().mix(warm, 0.5);

        // -- Check
        assert_eq!(both.darkest, Color::from_rgb(20, 100, 20));
        assert_eq!(both.lightest, Color::from_rgb(240, 180, 250));
        assert_eq!(halfway.darkest, Color::from_rgb(100, 50, 10));
        assert_eq!(Backdrop::default().mix(warm, 1.), warm);

        Ok(())
    }

    #[test]
    fn test_theme_contrast_readable_opacity_reads_over_every_colour_in_the_range() -> Result<()> {
        // -- Setup & Fixtures
        // Colours inside the range that are neither of its ends.
        let range = Backdrop {
            darkest: Color::from_rgb(40, 90, 20),
            lightest: Color::from_rgb(210, 160, 250),
        };
        let inside = [
            Color::from_rgb(40, 160, 250),
            Color::from_rgb(210, 90, 20),
            Color::from_rgb(120, 120, 120),
            Color::from_rgb(40, 90, 250),
        ];
        let glass = surface(&GLASS_INKS, &[ControlState::Resting]);

        // -- Exec
        let opacity = glass
            .readable_opacity(Opacity::from_percent(0), range)
            .ok_or("Should find a readable opacity")?;

        // -- Check
        for behind in inside {
            let shown = glass.tint.with_opacity(opacity).over(behind);
            for ink in GLASS_INKS {
                assert!(ink.contrast_ratio(shown) >= MIN_TEXT_CONTRAST, "{behind}");
            }
        }

        Ok(())
    }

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
