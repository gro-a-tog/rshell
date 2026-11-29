//! Theme tokens and layered configuration resolution.
//!
//! This module resolves material tokens once and retains provenance. All
//! token resolution is pure Rust so it can be tested without a display.
//! GPUI rendering lives in `materials.rs`.

pub mod materials;

use std::{collections::BTreeMap, fmt, path::PathBuf};

/// One layer of configuration, ordered from lowest to highest precedence.
///
/// The shell reads built-in defaults, then system, then user, then session
/// Provenance is retained
/// so the resolved value's origin can be reported or logged.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum ConfigLayer {
    BuiltIn,
    System,
    User,
    Session,
}

impl ConfigLayer {
    pub fn name(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::System => "system",
            Self::User => "user",
            Self::Session => "session",
        }
    }
}

/// Where a resolved token value came from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Provenance {
    pub layer: ConfigLayer,
    pub source: Option<PathBuf>,
}

impl Provenance {
    pub fn built_in() -> Self {
        Self {
            layer: ConfigLayer::BuiltIn,
            source: None,
        }
    }

    pub fn from_file(layer: ConfigLayer, path: impl Into<PathBuf>) -> Self {
        Self {
            layer,
            source: Some(path.into()),
        }
    }
}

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

    pub const fn opaque(red: u8, green: u8, blue: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha: 255,
        }
    }

    pub const fn black() -> Self {
        Self::opaque(0, 0, 0)
    }

    pub const fn white() -> Self {
        Self::opaque(255, 255, 255)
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

    pub fn to_rgba_string(self) -> String {
        format!(
            "rgba({},{},{},{:.2})",
            self.red,
            self.green,
            self.blue,
            self.alpha as f64 / 255.0
        )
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

/// Material density: how opaque or translucent a surface is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialDensity {
    /// Fully opaque content surface. Paper never blurs text or working areas.
    Opaque,
    /// Quiet contrast, no keyboard focus by default. Ambient glass.
    AmbientGlass,
    /// Denser tint; text remains legible over difficult wallpaper. Utility glass.
    UtilityGlass,
    /// Anchor to the source, open inward, dismiss predictably. Frost.
    Frost,
}

/// Shape density for borders and corners.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shape {
    /// Sharp rectangular corners.
    Square,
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
            glass: Color::opaque(0xEC, 0xEE, 0xF2),
            utility: Color::opaque(0xE6, 0xE9, 0xEE),
            frost: Color::opaque(0xF6, 0xF8, 0xFB),
            edge: Color::opaque(0x2E, 0x34, 0x36),
        }
    }
}

/// One resolved material token.
#[derive(Clone, Copy, Debug)]
pub struct MaterialToken {
    pub kind: MaterialType,
    pub density: MaterialDensity,
    pub shape: Shape,
    pub radius: f32,
    pub background: Color,
    pub border: Option<Color>,
    pub border_width: f32,
    pub text: Color,
}

/// Typography token.
#[derive(Clone, Copy, Debug)]
pub struct TypeToken {
    pub size: f32,
    pub weight: u16,
    pub tracking: f32,
}

/// Focus token: ring width and color.
#[derive(Clone, Copy, Debug)]
pub struct FocusToken {
    pub width: f32,
    pub color: Color,
}

/// Motion token: duration in ms and easing name.
#[derive(Clone, Copy, Debug)]
pub struct MotionToken {
    pub duration_ms: u32,
    pub easing: &'static str,
}

/// The complete resolved token set.
#[derive(Clone, Debug)]
pub struct Tokens {
    pub ambient: MaterialToken,
    pub utility: MaterialToken,
    pub paper: MaterialToken,
    pub droplet: MaterialToken,
    pub frost: MaterialToken,
    pub type_token: TypeToken,
    pub focus: FocusToken,
    pub motion: MotionToken,
    pub scale: f32,
    pub preferences: Preferences,
    pub fallbacks: Fallbacks,
    /// Primary ink for paper surfaces (`#2E3436`).
    pub ink_primary: Color,
    /// Secondary ink for paper surfaces (`#656769`).
    pub ink_secondary: Color,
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
        let ink_primary = Color::opaque(0x2E, 0x34, 0x36);
        let ink_secondary = Color::opaque(0x65, 0x67, 0x69);
        let ink_glass = Color::opaque(0x4B, 0x50, 0x52);
        let ink_glass_secondary = Color::opaque(0x65, 0x67, 0x69);
        let accent = Color::opaque(0x35, 0x84, 0xE4);
        let accent_ink = Color::opaque(0x1A, 0x5F, 0xB4);
        let edge = Color::new(0, 0, 0, 20);

        Self {
            ambient: MaterialToken {
                kind: MaterialType::Ambient,
                density: MaterialDensity::AmbientGlass,
                shape: Shape::Rounded,
                radius: 12.0,
                background: Color::new(0xFA, 0xFA, 0xF9, 133),
                border: Some(Color::new(0, 0, 0, 31)),
                border_width: 1.0,
                text: ink_glass,
            },
            utility: MaterialToken {
                kind: MaterialType::Utility,
                density: MaterialDensity::UtilityGlass,
                shape: Shape::Rounded,
                radius: 10.0,
                background: Color::new(0xEC, 0xEE, 0xF2, 166),
                border: Some(Color::new(0, 0, 0, 26)),
                border_width: 1.0,
                text: ink_glass,
            },
            paper: MaterialToken {
                kind: MaterialType::Paper,
                density: MaterialDensity::Opaque,
                shape: Shape::Rounded,
                radius: 14.0,
                background: Color::opaque(0xFF, 0xFE, 0xFC),
                border: Some(edge),
                border_width: 1.0,
                text: ink_primary,
            },
            droplet: MaterialToken {
                kind: MaterialType::Droplet,
                density: MaterialDensity::Opaque,
                shape: Shape::Pill,
                radius: 9999.0,
                // The droplet body is a white underlay with the accent wash
                // over it. It reads as tinted water, not as clear glass.
                background: Color::opaque(0xCF, 0xE2, 0xF9),
                // A one pixel refraction edge in the accent ink at 12%.
                border: Some(Color::new(0x1A, 0x5F, 0xB4, 31)),
                border_width: 1.0,
                text: accent_ink,
            },
            frost: MaterialToken {
                kind: MaterialType::Frost,
                density: MaterialDensity::Frost,
                shape: Shape::Rounded,
                radius: 14.0,
                background: Color::new(0xF2, 0xF7, 0xFC, 128),
                border: Some(Color::new(0, 0, 0, 31)),
                border_width: 1.0,
                text: ink_primary,
            },
            type_token: TypeToken {
                size: 13.0,
                weight: 400,
                tracking: 0.0,
            },
            focus: FocusToken {
                width: 2.0,
                color: accent,
            },
            motion: MotionToken {
                duration_ms: 200,
                easing: "ease-out",
            },
            scale: 1.0,
            preferences: Preferences::default(),
            fallbacks: Fallbacks::meniscus(),
            ink_primary,
            ink_secondary,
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
        let background = Color::opaque(tint(color.red), tint(color.green), tint(color.blue));
        let mut ink = color;
        while ink.contrast_ratio(background) < 4.5
            || ink.contrast_ratio(self.paper.background) < 4.5
        {
            let darken = |channel| (u16::from(channel) * 3 / 4) as u8;
            ink = Color::opaque(darken(ink.red), darken(ink.green), darken(ink.blue));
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

#[cfg(test)]
mod wallpaper_accent_tests {
    use super::*;

    #[test]
    fn wallpaper_accent_keeps_ink_readable_and_restores_the_default() {
        let mut tokens = Tokens::built_in();
        let color = Color::opaque(250, 240, 20);
        tokens.set_wallpaper_accent(Some(color));
        assert_eq!(tokens.focus.color, color);
        assert!(tokens.accent_ink.contrast_ratio(tokens.droplet.background) >= 4.5);
        assert!(tokens.accent_ink.contrast_ratio(tokens.paper.background) >= 4.5);
        tokens.set_wallpaper_accent(None);
        let default = Tokens::built_in();
        assert_eq!(tokens.accent, default.accent);
        assert_eq!(tokens.droplet.background, default.droplet.background);
        assert_eq!(tokens.droplet.text, default.droplet.text);
    }
}

/// Layered configuration source.
#[derive(Clone, Debug, Default)]
pub struct ConfigSource {
    layers: BTreeMap<ConfigLayer, BTreeMap<String, serde_json::Value>>,
}

impl ConfigSource {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, layer: ConfigLayer, key: impl Into<String>, value: serde_json::Value) {
        self.layers
            .entry(layer)
            .or_default()
            .insert(key.into(), value);
    }

    pub fn get(&self, key: &str) -> Option<(ConfigLayer, &serde_json::Value)> {
        // Highest precedence wins: Session > User > System > BuiltIn.
        for layer in [
            ConfigLayer::Session,
            ConfigLayer::User,
            ConfigLayer::System,
            ConfigLayer::BuiltIn,
        ] {
            if let Some(map) = self.layers.get(&layer)
                && let Some(value) = map.get(key)
            {
                return Some((layer, value));
            }
        }
        None
    }

    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }
}

/// Resolves configuration once and retains provenance.
#[derive(Clone, Debug)]
pub struct ConfigResolver {
    source: ConfigSource,
}

impl ConfigResolver {
    pub fn new(source: ConfigSource) -> Self {
        Self { source }
    }

    pub fn resolve_color(&self, key: &str, fallback: Color) -> (Color, Provenance) {
        let (layer, value) = match self.source.get(key) {
            Some(found) => found,
            None => return (fallback, Provenance::built_in()),
        };
        let color = parse_color(value).unwrap_or(fallback);
        let provenance = Provenance::from_file(layer, PathBuf::from(key));
        (color, provenance)
    }

    pub fn resolve_f32(&self, key: &str, fallback: f32) -> (f32, Provenance) {
        let (layer, value) = match self.source.get(key) {
            Some(found) => found,
            None => return (fallback, Provenance::built_in()),
        };
        let num = value.as_f64().map(|v| v as f32).unwrap_or(fallback);
        let provenance = Provenance::from_file(layer, PathBuf::from(key));
        (num, provenance)
    }

    pub fn resolve_str(&self, key: &str, fallback: &str) -> (String, Provenance) {
        let (layer, value) = match self.source.get(key) {
            Some(found) => found,
            None => return (fallback.to_owned(), Provenance::built_in()),
        };
        let text = value.as_str().unwrap_or(fallback);
        let provenance = Provenance::from_file(layer, PathBuf::from(key));
        (text.to_owned(), provenance)
    }

    pub fn layer_count(&self) -> usize {
        self.source.layer_count()
    }
}

fn parse_color(value: &serde_json::Value) -> Option<Color> {
    let s = value.as_str()?;
    let s = s.trim_start_matches('#');
    if s.len() == 6 {
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        return Some(Color::opaque(r, g, b));
    }
    if s.len() == 8 {
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        let a = u8::from_str_radix(&s[6..8], 16).ok()?;
        return Some(Color::new(r, g, b, a));
    }
    None
}

/// Minimum WCAG contrast ratio for body text against its background.
pub const MIN_TEXT_CONTRAST: f64 = 4.5;

/// Checks that text is readable against a background at a given scale.
pub fn text_readable(text: Color, background: Color, scale: f32) -> bool {
    let _ = scale; // scale does not change contrast; kept for future scale-aware checks.
    text.contrast_ratio(background) >= MIN_TEXT_CONTRAST
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_tokens_have_required_materials() {
        let tokens = Tokens::built_in();
        assert_eq!(tokens.paper.density, MaterialDensity::Opaque);
        assert_eq!(tokens.ambient.density, MaterialDensity::AmbientGlass);
        assert_eq!(tokens.utility.density, MaterialDensity::UtilityGlass);
        assert_eq!(tokens.frost.density, MaterialDensity::Frost);
        assert_eq!(tokens.droplet.shape, Shape::Pill);
    }

    #[test]
    fn paper_text_meets_minimum_contrast() {
        let tokens = Tokens::built_in();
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
    }

    #[test]
    fn config_layer_precedence_is_session_over_user_over_system_over_built_in() {
        let mut source = ConfigSource::new();
        source.insert(
            ConfigLayer::BuiltIn,
            "color.primary",
            serde_json::json!("#ff0000"),
        );
        source.insert(
            ConfigLayer::User,
            "color.primary",
            serde_json::json!("#00ff00"),
        );
        source.insert(
            ConfigLayer::Session,
            "color.primary",
            serde_json::json!("#0000ff"),
        );

        let resolver = ConfigResolver::new(source);
        let (color, prov) = resolver.resolve_color("color.primary", Color::black());
        assert_eq!(color, Color::opaque(0, 0, 255));
        assert_eq!(prov.layer, ConfigLayer::Session);
    }

    #[test]
    fn missing_key_returns_built_in_fallback() {
        let resolver = ConfigResolver::new(ConfigSource::new());
        let (color, prov) = resolver.resolve_color("color.missing", Color::white());
        assert_eq!(color, Color::white());
        assert_eq!(prov.layer, ConfigLayer::BuiltIn);
    }

    #[test]
    fn contrast_ratio_is_symmetric_and_self_is_one() {
        let red = Color::opaque(255, 0, 0);
        let white = Color::white();
        assert!((red.contrast_ratio(white) - white.contrast_ratio(red)).abs() < 0.001);
        assert!((white.contrast_ratio(white) - 1.0).abs() < 0.001);
    }

    #[test]
    fn config_source_tracks_layer_count() {
        let mut source = ConfigSource::new();
        assert_eq!(source.layer_count(), 0);
        source.insert(ConfigLayer::BuiltIn, "a", serde_json::json!(1));
        assert_eq!(source.layer_count(), 1);
        source.insert(ConfigLayer::BuiltIn, "b", serde_json::json!(2));
        assert_eq!(source.layer_count(), 1);
        source.insert(ConfigLayer::User, "c", serde_json::json!(3));
        assert_eq!(source.layer_count(), 2);
    }

    #[test]
    fn luminance_and_contrast_detect_unreadable_pairs() {
        let black = Color::black();
        let dark_gray = Color::opaque(40, 40, 40);
        // Black on dark gray fails minimum contrast.
        assert!(!text_readable(black, dark_gray, 1.0));
        let white = Color::white();
        assert!(text_readable(white, dark_gray, 1.0));
    }
}
