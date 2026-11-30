//! The resolved tokens views draw with: the Meniscus token set under the
//! user's appearance preferences and the wallpaper accent.

use crate::theme::color::{Color, MIN_TEXT_CONTRAST};
use crate::theme::meniscus::{Fallbacks, Meniscus, Palette, Radii};
use crate::theme::motion::Motion;
use crate::theme::preferences::Preferences;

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

/// One resolved material.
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
///
/// The fields are the values views draw with. They are derived from the
/// Meniscus tokens, the preferences, and the wallpaper accent, so they change
/// only through [`Tokens::set_preferences`] and [`Tokens::set_wallpaper_accent`].
#[derive(Clone, Debug)]
pub struct Tokens {
    pub ambient: MaterialToken,
    pub utility: MaterialToken,
    pub paper: MaterialToken,
    pub droplet: MaterialToken,
    pub frost: MaterialToken,
    pub focus: FocusToken,
    pub fallbacks: Fallbacks,

    /// The designed colours.
    pub colors: Palette,

    /// The accent in use: the token's, or the wallpaper's.
    pub accent: Color,

    /// The ink for the accent in use.
    pub accent_ink: Color,

    /// The hairline under the bar and around panels.
    pub hairline: Color,

    /// The fill of a pane the compositor draws a window below, such as the
    /// workspace drag pane: frost thinned so that window shows. Text on it
    /// needs a frost backing.
    pub see_through: Color,

    pub radii: Radii,
    pub motion: Motion,
    preferences: Preferences,
    meniscus: Meniscus,
    wallpaper_accent: Option<Color>,
}

// region:    --- Tokens

impl Tokens {
    /// Resolve a token set under preferences, with the built-in accent.
    pub fn new(meniscus: Meniscus, preferences: Preferences) -> Self {
        Self::resolve(meniscus, preferences, None)
    }

    /// The preferences the tokens are resolved under.
    pub fn preferences(&self) -> Preferences {
        self.preferences
    }

    pub fn set_preferences(&mut self, preferences: Preferences) {
        *self = Self::resolve(self.meniscus, preferences, self.wallpaper_accent);
    }

    /// Take the accent from the wallpaper, or restore the token accent with `None`.
    pub fn set_wallpaper_accent(&mut self, accent: Option<Color>) {
        *self = Self::resolve(self.meniscus, self.preferences, accent);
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

    fn resolve(
        meniscus: Meniscus,
        preferences: Preferences,
        wallpaper_accent: Option<Color>,
    ) -> Self {
        let Meniscus {
            colors,
            glass,
            paper,
            frost,
            droplet,
            fallback,
            radii,
            motion,
            ..
        } = meniscus;
        let accent = wallpaper_accent.unwrap_or(colors.accent);
        let (accent_ink, droplet_body) = match wallpaper_accent {
            Some(color) => wallpaper_droplet(color, colors.paper),
            None => (colors.accent_ink, droplet.body),
        };

        Self {
            ambient: MaterialToken {
                shape: Shape::Rounded,
                radius: radii.group,
                background: glass.tint.with_opacity(glass.opacity),
                border: Some(glass.rim.dark),
                border_width: 1.,
                text: colors.ink_glass,
            },
            utility: MaterialToken {
                shape: Shape::Rounded,
                radius: radii.field,
                background: glass
                    .utility_tint
                    .with_opacity(glass.opacity.stacked(glass.utility_opacity)),
                border: Some(glass.hairline),
                border_width: 1.,
                text: colors.ink_glass,
            },
            paper: MaterialToken {
                shape: Shape::Rounded,
                radius: radii.container,
                background: colors.paper,
                border: Some(paper.edge),
                border_width: 1.,
                text: colors.ink,
            },
            droplet: MaterialToken {
                shape: Shape::Pill,
                radius: 9999.,
                background: droplet_body,
                border: Some(accent_ink.with_opacity(droplet.refraction.opacity)),
                border_width: 1.,
                text: accent_ink,
            },
            frost: MaterialToken {
                shape: Shape::Rounded,
                radius: radii.container,
                background: frost.tint.with_opacity(frost.popover_opacity),
                border: Some(frost.rim.dark),
                border_width: 1.,
                text: colors.ink,
            },
            focus: FocusToken { color: accent },
            fallbacks: fallback,
            colors,
            accent,
            accent_ink,
            hairline: glass.hairline,
            see_through: frost.tint.with_opacity(frost.see_through_opacity),
            radii,
            motion,
            preferences,
            meniscus,
            wallpaper_accent,
        }
    }
}

impl Default for Tokens {
    /// The built-in Meniscus tokens under default preferences.
    fn default() -> Self {
        Self::new(Meniscus::default(), Preferences::default())
    }
}

// endregion: --- Tokens

// region:    --- Support

/// The droplet body and accent ink for a wallpaper accent.
///
/// The body is the accent lifted toward white. The ink starts as the accent
/// and darkens until it reads on both the body and paper.
fn wallpaper_droplet(accent: Color, paper: Color) -> (Color, Color) {
    let tint = |channel| (u16::from(channel) / 5 + 204) as u8;
    let body = Color::from_rgb(tint(accent.red), tint(accent.green), tint(accent.blue));
    let mut ink = accent;
    while ink.contrast_ratio(body) < MIN_TEXT_CONTRAST
        || ink.contrast_ratio(paper) < MIN_TEXT_CONTRAST
    {
        let darken = |channel| (u16::from(channel) * 3 / 4) as u8;
        ink = Color::from_rgb(darken(ink.red), darken(ink.green), darken(ink.blue));
    }
    (ink, body)
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_theme_tokens_set_wallpaper_accent_keeps_ink_readable_and_restores_default() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();
        let color = Color::from_rgb(250, 240, 20);

        // -- Exec & Check
        tokens.set_wallpaper_accent(Some(color));
        assert_eq!(tokens.focus.color, color);
        assert!(tokens.accent_ink.contrast_ratio(tokens.droplet.background) >= MIN_TEXT_CONTRAST);
        assert!(tokens.accent_ink.contrast_ratio(tokens.paper.background) >= MIN_TEXT_CONTRAST);
        tokens.set_wallpaper_accent(None);
        let default = Tokens::default();
        assert_eq!(tokens.accent, default.accent);
        assert_eq!(tokens.droplet.background, default.droplet.background);
        assert_eq!(tokens.droplet.text, default.droplet.text);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_set_preferences_keeps_the_wallpaper_accent() -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();
        let color = Color::from_rgb(200, 100, 50);
        tokens.set_wallpaper_accent(Some(color));

        // -- Exec
        tokens.set_preferences(Preferences {
            reduced_motion: true,
            ..Preferences::default()
        });

        // -- Check
        assert!(tokens.preferences().reduced_motion);
        assert_eq!(tokens.accent, color);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_default_keeps_the_materials_rshell_has_drawn() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        assert_eq!(tokens.droplet.shape, Shape::Pill);
        assert_eq!(tokens.ambient.background, Color::new(0xFA, 0xFA, 0xF9, 133));
        assert_eq!(tokens.utility.background, Color::new(0xEC, 0xEE, 0xF2, 166));
        assert_eq!(tokens.paper.border, Some(Color::new(0, 0, 0, 20)));
        assert_eq!(
            tokens.droplet.border,
            Some(Color::new(0x1A, 0x5F, 0xB4, 31))
        );
        assert_eq!(tokens.hairline, Color::new(0, 0, 0, 26));

        Ok(())
    }

    #[test]
    fn test_theme_tokens_default_paper_text_meets_minimum_contrast() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        assert!(tokens.paper.text.contrast_ratio(tokens.paper.background) >= MIN_TEXT_CONTRAST);

        Ok(())
    }
}

// endregion: --- Tests
