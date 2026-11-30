//! sRGB colours with straight alpha, opacity, and WCAG contrast.

use std::fmt;
use std::str::FromStr;

/// Minimum WCAG contrast ratio for body text against its background.
pub const MIN_TEXT_CONTRAST: f64 = 4.5;

/// The least contrast a mark that carries meaning without text may have
/// against what it is drawn on, such as the dock's running dot (WCAG 1.4.11).
pub const MIN_MARK_CONTRAST: f64 = 3.;

/// A colour in sRGB with straight (not premultiplied) alpha.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

/// An opacity in whole percent, from 0 to 100.
///
/// The design language writes every tint as a colour "at" a percentage, such
/// as `#FAFAF9` at 52%. `Opacity` keeps that unit, and [`Opacity::alpha`]
/// converts it to the 8-bit alpha a [`Color`] carries.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Opacity(u8);

// region:    --- Color

impl Color {
    pub const fn new(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    pub const fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self::new(red, green, blue, 255)
    }

    pub const fn black() -> Self {
        Self::from_rgb(0, 0, 0)
    }

    pub const fn white() -> Self {
        Self::from_rgb(255, 255, 255)
    }

    /// The same colour at another opacity.
    pub const fn with_opacity(self, opacity: Opacity) -> Self {
        Self {
            alpha: opacity.alpha(),
            ..self
        }
    }

    /// This colour moved toward `target` by `amount`, from 0 (unchanged) to 1
    /// (`target`). Every channel moves, alpha included, so mixing a
    /// translucent fill toward an opaque colour also makes it more opaque.
    pub fn mix(self, target: Color, amount: f32) -> Color {
        let amount = amount.clamp(0., 1.);
        let channel = |from: u8, to: u8| {
            (f32::from(from) + (f32::from(to) - f32::from(from)) * amount).round() as u8
        };
        Color::new(
            channel(self.red, target.red),
            channel(self.green, target.green),
            channel(self.blue, target.blue),
            channel(self.alpha, target.alpha),
        )
    }

    /// This colour drawn over `backdrop` with source-over blending in sRGB,
    /// as the compositor blends a translucent surface over what is behind it.
    pub fn over(self, backdrop: Color) -> Color {
        let source = f32::from(self.alpha) / 255.;
        let behind = f32::from(backdrop.alpha) / 255. * (1. - source);
        let alpha = source + behind;
        if alpha == 0. {
            return Color::new(0, 0, 0, 0);
        }
        let channel = |top: u8, bottom: u8| {
            ((f32::from(top) * source + f32::from(bottom) * behind) / alpha).round() as u8
        };
        Color::new(
            channel(self.red, backdrop.red),
            channel(self.green, backdrop.green),
            channel(self.blue, backdrop.blue),
            (alpha * 255.).round() as u8,
        )
    }

    /// Relative luminance per WCAG (sRGB linearized). Alpha is ignored.
    pub fn luminance(self) -> f64 {
        let to_linear = |c: u8| {
            let c = c as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let r = to_linear(self.red);
        let g = to_linear(self.green);
        let b = to_linear(self.blue);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// WCAG contrast ratio against another color. Alpha is ignored.
    pub fn contrast_ratio(self, other: Color) -> f64 {
        let l1 = self.luminance();
        let l2 = other.luminance();
        let lighter = l1.max(l2);
        let darker = l1.min(l2);
        (lighter + 0.05) / (darker + 0.05)
    }
}

/// Parse `#RRGGBB` or `#RRGGBBAA`, the CSS hex forms.
impl FromStr for Color {
    type Err = crate::Error;

    fn from_str(text: &str) -> crate::Result<Self> {
        let invalid =
            || crate::Error::custom(format!("`{text}` is not a #RRGGBB or #RRGGBBAA colour"));
        let digits = text.strip_prefix('#').ok_or_else(invalid)?;
        if !matches!(digits.len(), 6 | 8) || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let channel = |index: usize| {
            digits
                .get(index..index + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(invalid)
        };
        let alpha = if digits.len() == 8 { channel(6)? } else { 255 };
        Ok(Self::new(channel(0)?, channel(2)?, channel(4)?, alpha))
    }
}

/// Print the CSS hex form that [`Color::from_str`] reads back.
impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.red, self.green, self.blue)?;
        if self.alpha != 255 {
            write!(f, "{:02X}", self.alpha)?;
        }
        Ok(())
    }
}

// endregion: --- Color

// region:    --- Opacity

impl Opacity {
    /// An opacity from whole percent. Values above 100 saturate to 100.
    pub const fn from_percent(percent: u8) -> Self {
        Self(if percent > 100 { 100 } else { percent })
    }

    pub const fn percent(self) -> u8 {
        self.0
    }

    /// The opacity of this layer with `upper` laid over it: 52% under 27% is 65%.
    /// Rounds to the nearest whole percent.
    pub fn stacked(self, upper: Opacity) -> Self {
        let (lower, upper) = (u16::from(self.0), u16::from(upper.0));
        Self::from_percent(((lower * 100 + upper * (100 - lower) + 50) / 100) as u8)
    }

    /// The nearest 8-bit alpha, rounding half up: 52% is 133 and 12% is 31.
    pub const fn alpha(self) -> u8 {
        ((self.0 as u16 * 255 + 50) / 100) as u8
    }
}

impl TryFrom<u8> for Opacity {
    type Error = crate::Error;

    fn try_from(percent: u8) -> crate::Result<Self> {
        if percent > 100 {
            return Err(format!("an opacity is a percentage from 0 to 100, got {percent}").into());
        }
        Ok(Self(percent))
    }
}

impl From<Opacity> for u8 {
    fn from(opacity: Opacity) -> Self {
        opacity.0
    }
}

impl fmt::Display for Opacity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.0)
    }
}

// endregion: --- Opacity

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_theme_color_from_str_reads_both_hex_forms() -> Result<()> {
        // -- Exec
        let opaque: Color = "#FAFAF9".parse()?;
        let translucent: Color = "#0000001f".parse()?;

        // -- Check
        assert_eq!(opaque, Color::from_rgb(0xFA, 0xFA, 0xF9));
        assert_eq!(translucent, Color::new(0, 0, 0, 0x1F));

        Ok(())
    }

    #[test]
    fn test_theme_color_from_str_rejects_other_forms() -> Result<()> {
        // -- Exec & Check
        for text in ["FAFAF9", "#FFF", "#FAFAF9F", "#GGGGGG", "#FAFAF9 52%", ""] {
            assert!(text.parse::<Color>().is_err(), "{text} should not parse");
        }

        Ok(())
    }

    #[test]
    fn test_theme_color_display_round_trips_through_from_str() -> Result<()> {
        // -- Setup & Fixtures
        let colors = [
            Color::from_rgb(0x2E, 0x34, 0x36),
            Color::new(255, 255, 255, 179),
        ];

        // -- Exec & Check
        for color in colors {
            assert_eq!(color.to_string().parse::<Color>()?, color);
        }
        assert_eq!(colors[0].to_string(), "#2E3436");

        Ok(())
    }

    #[test]
    fn test_theme_color_contrast_ratio_is_symmetric_and_self_is_one() -> Result<()> {
        // -- Setup & Fixtures
        let red = Color::from_rgb(255, 0, 0);
        let white = Color::white();

        // -- Exec & Check
        assert!((red.contrast_ratio(white) - white.contrast_ratio(red)).abs() < 0.001);
        assert!((white.contrast_ratio(white) - 1.0).abs() < 0.001);
        assert!((Color::black().contrast_ratio(white) - 21.0).abs() < 0.001);

        Ok(())
    }

    #[test]
    fn test_theme_color_over_blends_a_tint_onto_its_backdrop() -> Result<()> {
        // -- Setup & Fixtures
        let glass = Color::from_rgb(0xFA, 0xFA, 0xF9).with_opacity(Opacity::from_percent(52));

        // -- Exec & Check
        assert_eq!(glass.over(Color::black()), Color::from_rgb(130, 130, 130));
        assert_eq!(glass.over(Color::white()), Color::from_rgb(252, 252, 252));
        assert_eq!(Color::white().over(Color::black()), Color::white());
        assert_eq!(Color::new(0, 0, 0, 0).over(Color::white()), Color::white());

        Ok(())
    }

    #[test]
    fn test_theme_color_opacity_alpha_matches_the_design_language() -> Result<()> {
        // -- Exec & Check
        // The design language's percentages map to the alphas rshell has
        // always drawn with: 52% glass, 50% frost, 12% rim, 8% paper edge.
        assert_eq!(Opacity::from_percent(52).alpha(), 133);
        assert_eq!(Opacity::from_percent(50).alpha(), 128);
        assert_eq!(Opacity::from_percent(12).alpha(), 31);
        assert_eq!(Opacity::from_percent(8).alpha(), 20);
        assert_eq!(Opacity::from_percent(250).percent(), 100);

        Ok(())
    }

    #[test]
    fn test_theme_color_opacity_try_from_rejects_above_one_hundred() -> Result<()> {
        // -- Exec & Check
        assert_eq!(Opacity::try_from(100)?.percent(), 100);
        assert!(Opacity::try_from(101).is_err());

        Ok(())
    }
}

// endregion: --- Tests
