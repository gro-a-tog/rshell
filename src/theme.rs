//! Theme tokens.
//!
//! All token resolution is pure Rust so it can be tested without a display.
//! GPUI rendering lives in `materials.rs`.

pub mod materials;

use std::fmt;

/// A color in sRGB with alpha.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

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
        Self {
            red,
            green,
            blue,
            alpha: 255,
        }
    }

    pub const fn black() -> Self {
        Self::from_rgb(0, 0, 0)
    }

    pub const fn white() -> Self {
        Self::from_rgb(255, 255, 255)
    }

    /// Relative luminance per WCAG (sRGB linearized).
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

    /// WCAG contrast ratio against another color.
    pub fn contrast_ratio(self, other: Color) -> f64 {
        let l1 = self.luminance();
        let l2 = other.luminance();
        let lighter = l1.max(l2);
        let darker = l1.min(l2);
        (lighter + 0.05) / (darker + 0.05)
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#{:02x}{:02x}{:02x}@{}/255",
            self.red, self.green, self.blue, self.alpha
        )
    }
}

/// Shape density for borders and corners.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shape {
    /// Slightly rounded.
    Rounded,

    /// Fully rounded / pill-shaped.
    Pill,
}

/// Material type: the role a surface plays.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialType {
    /// Background dock frame, quiet indicators.
    Ambient,

    /// Launcher navigation and quick-setting lists.
    Utility,

    /// Search fields, sustained reading, detailed configuration.
    Paper,

    /// One main action in the current panel.
    Droplet,

    /// Toasts, menus, popovers, OSD.
    Frost,
}

/// Interaction state of a control.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum ControlState {
    #[default]
    Resting,
    Hovered,
    Focused,
    Pressed,
    Disabled,
}

/// Runtime appearance preferences.
///
/// Transparency is decoration, never structure. Every preference keeps the
/// same layout and actions; only material solidity and edges change.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Preferences {
    /// Replace translucent glass with solid tints.
    pub reduced_transparency: bool,

    /// Use solid surfaces with strong edges.
    pub high_contrast: bool,

    /// Keep the tint but ask the compositor for no blur.
    pub power_saver: bool,

    /// Suppress non-essential motion.
    pub reduced_motion: bool,
}

impl Preferences {
    /// Read preferences from the environment. Unknown values keep defaults.
    pub fn from_environment() -> Self {
        Self {
            reduced_transparency: env_flag("RSHELL_REDUCED_TRANSPARENCY"),
            high_contrast: env_flag("RSHELL_HIGH_CONTRAST"),
            power_saver: env_flag("RSHELL_POWER_SAVER"),
            reduced_motion: env_flag("RSHELL_REDUCED_MOTION"),
        }
    }
}

fn env_flag(name: &str) -> bool {
    match std::env::var(name) {
        Ok(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

/// Solid colors used when transparency is unavailable or unwanted.
#[derive(Clone, Copy, Debug)]
pub struct Fallbacks {
    pub glass: Color,
    pub utility: Color,
    pub frost: Color,
    pub edge: Color,
}

impl Fallbacks {
    pub fn meniscus() -> Self {
        Self {
            glass: Color::from_rgb(0xEC, 0xEE, 0xF2),
            utility: Color::from_rgb(0xE6, 0xE9, 0xEE),
            frost: Color::from_rgb(0xF6, 0xF8, 0xFB),
            edge: Color::from_rgb(0x2E, 0x34, 0x36),
        }
    }
}

/// One resolved material token.
#[derive(Clone, Copy, Debug)]
pub struct MaterialToken {
    pub shape: Shape,
    pub radius: f32,
    pub background: Color,
    pub border: Option<Color>,
    pub border_width: f32,
    pub text: Color,
}

/// Focus token: ring color.
#[derive(Clone, Copy, Debug)]
pub struct FocusToken {
    pub color: Color,
}

/// The complete resolved token set.
#[derive(Clone, Debug)]
pub struct Tokens {
    pub ambient: MaterialToken,
    pub utility: MaterialToken,
    pub paper: MaterialToken,
    pub droplet: MaterialToken,
    pub frost: MaterialToken,
    pub focus: FocusToken,
    pub preferences: Preferences,
    pub fallbacks: Fallbacks,

    /// Primary ink for glass surfaces (`#4B5052`).
    pub ink_glass: Color,

    /// Secondary ink for glass surfaces (`#656769`).
    ///
    /// The Meniscus foundation names `#656769` as Ink 2. It carries the
    /// secondary text on both paper and glass.
    pub ink_glass_secondary: Color,

    /// Accent (`#3584E4`).
    pub accent: Color,

    /// Accent ink (`#1A5FB4`).
    pub accent_ink: Color,
}

impl Tokens {
    /// Built-in Meniscus light reference.
    ///
    /// Values come from the Meniscus design extract: ambient glass tint, the
    /// utility layer, paper, frost, droplet, and the inks used on each.
    pub fn built_in() -> Self {
        let ink_primary = Color::from_rgb(0x2E, 0x34, 0x36);
        let ink_glass = Color::from_rgb(0x4B, 0x50, 0x52);
        let ink_glass_secondary = Color::from_rgb(0x65, 0x67, 0x69);
        let accent = Color::from_rgb(0x35, 0x84, 0xE4);
        let accent_ink = Color::from_rgb(0x1A, 0x5F, 0xB4);
        let edge = Color::new(0, 0, 0, 20);

        Self {
            ambient: MaterialToken {
                shape: Shape::Rounded,
                radius: 12.0,
                background: Color::new(0xFA, 0xFA, 0xF9, 133),
                border: Some(Color::new(0, 0, 0, 31)),
                border_width: 1.0,
                text: ink_glass,
            },
            utility: MaterialToken {
                shape: Shape::Rounded,
                radius: 10.0,
                background: Color::new(0xEC, 0xEE, 0xF2, 166),
                border: Some(Color::new(0, 0, 0, 26)),
                border_width: 1.0,
                text: ink_glass,
            },
            paper: MaterialToken {
                shape: Shape::Rounded,
                radius: 14.0,
                background: Color::from_rgb(0xFF, 0xFE, 0xFC),
                border: Some(edge),
                border_width: 1.0,
                text: ink_primary,
            },
            droplet: MaterialToken {
                shape: Shape::Pill,
                radius: 9999.0,
                // The droplet body is a white underlay with the accent wash
                // over it. It reads as tinted water, not as clear glass.
                background: Color::from_rgb(0xCF, 0xE2, 0xF9),
                // A one pixel refraction edge in the accent ink at 12%.
                border: Some(Color::new(0x1A, 0x5F, 0xB4, 31)),
                border_width: 1.0,
                text: accent_ink,
            },
            frost: MaterialToken {
                shape: Shape::Rounded,
                radius: 14.0,
                background: Color::new(0xF2, 0xF7, 0xFC, 128),
                border: Some(Color::new(0, 0, 0, 31)),
                border_width: 1.0,
                text: ink_primary,
            },
            focus: FocusToken { color: accent },
            preferences: Preferences::default(),
            fallbacks: Fallbacks::meniscus(),
            ink_glass,
            ink_glass_secondary,
            accent,
            accent_ink,
        }
    }

    /// Built-in tokens with preferences read from the environment.
    pub fn from_environment() -> Self {
        let mut tokens = Self::built_in();
        tokens.preferences = Preferences::from_environment();
        tokens
    }

    pub fn set_wallpaper_accent(&mut self, color: Option<Color>) {
        let default = Self::built_in();
        self.accent = color.unwrap_or(default.accent);
        self.focus.color = self.accent;
        let Some(color) = color else {
            self.accent_ink = default.accent_ink;
            self.droplet = default.droplet;
            return;
        };
        let tint = |channel| (u16::from(channel) / 5 + 204) as u8;
        let background = Color::from_rgb(tint(color.red), tint(color.green), tint(color.blue));
        let mut ink = color;
        while ink.contrast_ratio(background) < 4.5
            || ink.contrast_ratio(self.paper.background) < 4.5
        {
            let darken = |channel| (u16::from(channel) * 3 / 4) as u8;
            ink = Color::from_rgb(darken(ink.red), darken(ink.green), darken(ink.blue));
        }
        self.accent_ink = ink;
        self.droplet.background = background;
        self.droplet.text = ink;
        self.droplet.border = Some(Color { alpha: 31, ..ink });
    }

    pub fn material(&self, kind: MaterialType) -> MaterialToken {
        match kind {
            MaterialType::Ambient => self.ambient,
            MaterialType::Utility => self.utility,
            MaterialType::Paper => self.paper,
            MaterialType::Droplet => self.droplet,
            MaterialType::Frost => self.frost,
        }
    }
}

/// Minimum WCAG contrast ratio for body text against its background.
pub const MIN_TEXT_CONTRAST: f64 = 4.5;

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_theme_set_wallpaper_accent_keeps_ink_readable_and_restores_default() -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::built_in();
        let color = Color::from_rgb(250, 240, 20);

        // -- Exec & Check
        tokens.set_wallpaper_accent(Some(color));
        assert_eq!(tokens.focus.color, color);
        assert!(tokens.accent_ink.contrast_ratio(tokens.droplet.background) >= 4.5);
        assert!(tokens.accent_ink.contrast_ratio(tokens.paper.background) >= 4.5);
        tokens.set_wallpaper_accent(None);
        let default = Tokens::built_in();
        assert_eq!(tokens.accent, default.accent);
        assert_eq!(tokens.droplet.background, default.droplet.background);
        assert_eq!(tokens.droplet.text, default.droplet.text);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_built_in_has_required_materials() -> Result<()> {
        // -- Exec
        let tokens = Tokens::built_in();

        // -- Check
        assert_eq!(tokens.droplet.shape, Shape::Pill);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_built_in_paper_text_meets_minimum_contrast() -> Result<()> {
        // -- Exec
        let tokens = Tokens::built_in();

        // -- Check
        assert!(text_readable(
            tokens.paper.text,
            tokens.paper.background,
            1.0
        ));
        assert!(text_readable(
            tokens.paper.text,
            tokens.paper.background,
            4.0 / 3.0
        ));
        assert!(text_readable(
            tokens.paper.text,
            tokens.paper.background,
            5.0 / 3.0
        ));

        Ok(())
    }

    #[test]
    fn test_theme_contrast_ratio_is_symmetric_and_self_is_one() -> Result<()> {
        // -- Setup & Fixtures
        let red = Color::from_rgb(255, 0, 0);
        let white = Color::white();

        // -- Exec & Check
        assert!((red.contrast_ratio(white) - white.contrast_ratio(red)).abs() < 0.001);
        assert!((white.contrast_ratio(white) - 1.0).abs() < 0.001);

        Ok(())
    }

    #[test]
    fn test_theme_contrast_ratio_detects_unreadable_pairs() -> Result<()> {
        // -- Setup & Fixtures
        let black = Color::black();
        let dark_gray = Color::from_rgb(40, 40, 40);
        let white = Color::white();

        // -- Exec & Check
        // Black on dark gray fails minimum contrast.
        assert!(!text_readable(black, dark_gray, 1.0));
        assert!(text_readable(white, dark_gray, 1.0));

        Ok(())
    }

    // -- Test Support

    /// Checks that text is readable against a background at a given scale.
    fn text_readable(text: Color, background: Color, scale: f32) -> bool {
        let _ = scale; // scale does not change contrast; kept for future scale-aware checks.
        text.contrast_ratio(background) >= MIN_TEXT_CONTRAST
    }
}

// endregion: --- Tests
