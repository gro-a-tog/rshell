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

/// One resolved material token.
#[derive(Clone, Copy, Debug)]
pub struct MaterialToken {
    pub kind: MaterialType,
    pub density: MaterialDensity,
    pub shape: Shape,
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
}

impl Tokens {
    /// Built-in light reference. Dark mode is intentionally not generated here;
    /// the design leaves dark mode open and a generated palette is not a
    /// designed dark theme.
    pub fn built_in() -> Self {
        let paper_bg = Color::opaque(255, 255, 255);
        let paper_text = Color::opaque(20, 20, 20);
        let ambient_bg = Color::new(240, 240, 240, 200);
        let utility_bg = Color::new(220, 220, 220, 210);
        let droplet_bg = Color::opaque(255, 255, 255);
        let frost_bg = Color::new(255, 255, 255, 180);

        Self {
            ambient: MaterialToken {
                kind: MaterialType::Ambient,
                density: MaterialDensity::AmbientGlass,
                shape: Shape::Rounded,
                background: ambient_bg,
                border: Some(Color::opaque(180, 180, 180)),
                border_width: 1.0,
                text: Color::opaque(40, 40, 40),
            },
            utility: MaterialToken {
                kind: MaterialType::Utility,
                density: MaterialDensity::UtilityGlass,
                shape: Shape::Rounded,
                background: utility_bg,
                border: Some(Color::opaque(170, 170, 170)),
                border_width: 1.0,
                text: Color::opaque(30, 30, 30),
            },
            paper: MaterialToken {
                kind: MaterialType::Paper,
                density: MaterialDensity::Opaque,
                shape: Shape::Rounded,
                background: paper_bg,
                border: None,
                border_width: 0.0,
                text: paper_text,
            },
            droplet: MaterialToken {
                kind: MaterialType::Droplet,
                density: MaterialDensity::Opaque,
                shape: Shape::Pill,
                background: droplet_bg,
                border: Some(Color::opaque(200, 200, 200)),
                border_width: 1.5,
                text: Color::opaque(20, 20, 20),
            },
            frost: MaterialToken {
                kind: MaterialType::Frost,
                density: MaterialDensity::Frost,
                shape: Shape::Rounded,
                background: frost_bg,
                border: Some(Color::opaque(210, 210, 210)),
                border_width: 1.0,
                text: Color::opaque(30, 30, 30),
            },
            type_token: TypeToken {
                size: 14.0,
                weight: 400,
                tracking: 0.0,
            },
            focus: FocusToken {
                width: 2.0,
                color: Color::opaque(70, 130, 255),
            },
            motion: MotionToken {
                duration_ms: 200,
                easing: "ease-out",
            },
            scale: 1.0,
        }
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
