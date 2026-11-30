//! The resolved tokens views draw with: the Meniscus token set under the
//! user's appearance preferences and the wallpaper accent.
//!
//! Resolution applies two of the design language's rules. Each translucent
//! material's tint opacity starts at its floor, the user's setting or the
//! token, and rises until its inks read (section 8, see `contrast`). And the
//! least concentric corner radius comes from the user's setting or the token
//! (section 3, see [`Radii::concentric`]).

use crate::theme::color::{Color, MIN_TEXT_CONTRAST, Opacity};
use crate::theme::contrast::{Backdrop, Surface};
use crate::theme::meniscus::{Controls, Fallbacks, Meniscus, Palette, Radii, Spacing};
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
///
/// Each state has its own signal (section 5.1: colour is never the only
/// one). `Focused` is where the keyboard is and nothing else: it draws the
/// focus ring. `Selected` is the chosen row or tab: it draws the selection
/// hug. A control that is on is a toggle, and a failure is danger ink with
/// an icon, so neither is a state here.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum ControlState {
    #[default]
    Resting,
    Hovered,

    /// Keyboard focus.
    Focused,

    /// The chosen one of a set, such as a list's selected row.
    Selected,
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

/// Focus token: the accent in use, and the ring keyboard focus draws.
#[derive(Clone, Copy, Debug)]
pub struct FocusToken {
    /// The accent in use, for an input's focused border.
    pub color: Color,

    /// The ring's colour: the accent at the ring's opacity.
    pub ring: Color,

    /// The ring's width in px.
    pub width: f32,

    /// The gap between a control and its ring in px.
    pub gap: f32,
}

/// The selection hug, resolved: what a selected row or tab draws.
#[derive(Clone, Copy, Debug)]
pub struct SelectionToken {
    /// The hug's fill, raised until `text` reads on it over frost.
    pub fill: Color,

    /// The hug's border, the accent at the token's opacity.
    pub border: Color,

    /// The label's ink, the accent ink. The label is bold.
    pub text: Color,
}

/// The tint opacities the translucent materials are drawn at, after the
/// contrast rule raised them from their floors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Opacities {
    pub glass: Opacity,
    pub frost: Opacity,
}

/// The complete resolved token set.
///
/// The fields are the values views draw with. They are derived from the
/// Meniscus tokens, the preferences, and the wallpaper accent, so they change
/// only through [`Tokens::set_preferences`] and [`Tokens::set_wallpaper_accent`].
/// [`Tokens::over`] derives the set for a surface whose backdrop is known.
#[derive(Clone, Debug)]
pub struct Tokens {
    pub ambient: MaterialToken,
    pub utility: MaterialToken,
    pub paper: MaterialToken,
    pub droplet: MaterialToken,
    pub frost: MaterialToken,

    /// Dark frost, the tooltip's material: a dark tint with light text.
    pub dark_frost: MaterialToken,
    pub focus: FocusToken,
    pub selection: SelectionToken,
    pub fallbacks: Fallbacks,

    /// The designed colours. Inks never change; materials rise to meet them.
    pub colors: Palette,

    /// The accent in use: the token's, or the wallpaper's.
    pub accent: Color,

    /// The ink for the accent in use.
    pub accent_ink: Color,

    /// The hairline under the bar and around panels.
    pub hairline: Color,

    /// The fill of a pane the compositor draws a window below, such as the
    /// workspace drag pane: frost thinned so that window shows, or solid
    /// frost when transparency is not wanted. Text on it needs a frost
    /// backing.
    pub see_through: Color,

    /// The tint opacities drawn, after the contrast rule.
    pub opacity: Opacities,

    /// The radii, with the least concentric radius the user chose.
    pub radii: Radii,
    pub spacing: Spacing,

    /// The sizes of the control shapes.
    pub controls: Controls,
    pub motion: Motion,
    preferences: Preferences,
    meniscus: Meniscus,
    wallpaper_accent: Option<Color>,
    backdrop: Backdrop,
}

/// A translucent material before the contrast rule: its tint, its solid
/// fallback, the opacity it may not go below, and the text drawn on it.
pub struct Translucent {
    /// The token key of the tint, for errors.
    pub key: &'static str,

    tint: Color,
    fallback: Color,
    floor: Opacity,
    inks: Vec<Color>,
    states: &'static [ControlState],
}

// region:    --- ControlState

impl ControlState {
    /// The states a control is drawn in with its material's own text. A
    /// disabled control's text is muted on purpose, and WCAG exempts it. A
    /// selected control draws the hug and the accent ink instead, which
    /// [`translucents`] checks on its own.
    pub const ENABLED: [Self; 4] = [Self::Resting, Self::Hovered, Self::Focused, Self::Pressed];

    /// A control's fill in this state, from its resting fill. Hovering
    /// lightens it with a trace of the accent, focus washes it with the
    /// accent, pressing darkens it, and disabling fades it toward white. A
    /// selection keeps the resting fill here, because its fill is the hug in
    /// [`Tokens::selection`], which does not depend on the material.
    pub fn fill(self, resting: Color, accent: Color) -> Color {
        match self {
            Self::Resting | Self::Selected => resting,
            Self::Hovered => resting.mix(Color::white(), 0.10).mix(accent, 0.04),
            Self::Focused => resting.mix(accent, 0.10),
            Self::Pressed => resting.mix(Color::black(), 0.10),
            Self::Disabled => resting.mix(Color::white(), 0.30),
        }
    }
}

// endregion: --- ControlState

// region:    --- Tokens

impl Tokens {
    /// Resolve a token set under preferences, with the built-in accent.
    pub fn new(meniscus: Meniscus, preferences: Preferences) -> Self {
        Self::resolve(meniscus, preferences, None, meniscus.contrast.backdrop())
    }

    /// The same tokens with their translucent tints raised against
    /// `backdrop`, for a surface whose backdrop is known.
    pub fn over(&self, backdrop: Backdrop) -> Self {
        if backdrop == self.backdrop {
            return self.clone();
        }
        Self::resolve(
            self.meniscus,
            self.preferences,
            self.wallpaper_accent,
            backdrop,
        )
    }

    /// The preferences the tokens are resolved under.
    pub fn preferences(&self) -> Preferences {
        self.preferences
    }

    /// The token set before preferences, as `tokens.toml` left it.
    pub fn meniscus(&self) -> &Meniscus {
        &self.meniscus
    }

    pub fn set_preferences(&mut self, preferences: Preferences) {
        *self = Self::resolve(
            self.meniscus,
            preferences,
            self.wallpaper_accent,
            self.backdrop,
        );
    }

    /// Take the accent from the wallpaper, or restore the token accent with `None`.
    pub fn set_wallpaper_accent(&mut self, accent: Option<Color>) {
        *self = Self::resolve(self.meniscus, self.preferences, accent, self.backdrop);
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

    /// The corner radius of anything placed directly in a frost panel's
    /// padding, by the concentric rule.
    pub fn inset_radius(&self) -> f32 {
        self.radii
            .concentric(self.radii.container, self.spacing.panel_padding)
    }

    fn resolve(
        meniscus: Meniscus,
        preferences: Preferences,
        wallpaper_accent: Option<Color>,
        backdrop: Backdrop,
    ) -> Self {
        let Meniscus {
            colors,
            glass,
            paper,
            frost,
            dark_frost,
            droplet,
            fallback,
            mut radii,
            spacing,
            controls,
            motion,
            ..
        } = meniscus;
        let accent = wallpaper_accent.unwrap_or(colors.accent);
        let (accent_ink, droplet_body) = match wallpaper_accent {
            Some(color) => wallpaper_droplet(color, colors.paper),
            None => (colors.accent_ink, droplet.body),
        };
        if let Some(minimum) = preferences.min_corner_radius {
            radii.minimum = f32::from(minimum);
        }

        // Transparency is decoration. When it is not wanted, each material
        // becomes its solid fallback, still lifted by its tint if its inks
        // need it. Power saving keeps the tint and only drops the blur.
        let solid = preferences.reduced_transparency || preferences.high_contrast;
        let [
            ambient,
            utility,
            frost_material,
            mut hug,
            dark_frost_material,
        ] = translucents(&meniscus, preferences);
        let (ambient_fill, glass_opacity) = ambient.resolve(solid, backdrop, accent);
        let (utility_fill, _) = utility.resolve(solid, backdrop, accent);
        let (frost_fill, frost_opacity) = frost_material.resolve(solid, backdrop, accent);
        // A selection hug is drawn on frost, so the frost over the backdrop
        // is what shows through it. Its tint rises until the accent ink in
        // use reads, and it turns solid with the frost under it.
        hug.inks = vec![accent_ink];
        let on_frost = Backdrop {
            darkest: frost_fill.over(backdrop.darkest),
            lightest: frost_fill.over(backdrop.lightest),
        };
        let (hug_fill, _) = hug.resolve(false, on_frost, accent);
        let hug_fill = if solid {
            hug_fill.over(frost_fill)
        } else {
            hug_fill
        };
        let (dark_frost_fill, _) = dark_frost_material.resolve(solid, backdrop, accent);
        // A see-through pane carries no text of its own, so the contrast rule
        // leaves its tint alone, but it never takes more tint than frost. It
        // turns solid with frost.
        let see_through = if solid {
            frost_fill
        } else {
            frost
                .tint
                .with_opacity(frost.see_through_opacity.min(frost_opacity))
        };

        Self {
            ambient: MaterialToken {
                shape: Shape::Rounded,
                radius: radii.group,
                background: ambient_fill,
                border: Some(glass.rim.dark),
                border_width: 1.,
                text: colors.ink_glass,
            },
            utility: MaterialToken {
                shape: Shape::Rounded,
                radius: radii.field,
                background: utility_fill,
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
                background: frost_fill,
                border: Some(frost.rim.dark),
                border_width: 1.,
                text: colors.ink,
            },
            dark_frost: MaterialToken {
                shape: Shape::Rounded,
                radius: radii.chip,
                background: dark_frost_fill,
                border: Some(dark_frost.rim.dark),
                border_width: 1.,
                text: colors.ink_inverse,
            },
            focus: FocusToken {
                color: accent,
                ring: accent.with_opacity(controls.focus.opacity),
                width: controls.focus.width,
                gap: controls.focus.gap,
            },
            selection: SelectionToken {
                fill: hug_fill,
                border: accent.with_opacity(controls.selection.border),
                text: accent_ink,
            },
            fallbacks: fallback,
            colors,
            accent,
            accent_ink,
            hairline: glass.hairline,
            see_through,
            opacity: Opacities {
                glass: glass_opacity,
                frost: frost_opacity,
            },
            radii,
            spacing,
            controls,
            motion,
            preferences,
            meniscus,
            wallpaper_accent,
            backdrop,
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

// region:    --- Translucent

/// The translucent materials, ambient glass, utility glass, frost, the
/// selection hug, and dark frost, with their floors under `preferences`.
pub fn translucents(meniscus: &Meniscus, preferences: Preferences) -> [Translucent; 5] {
    let Meniscus {
        colors,
        glass,
        frost,
        dark_frost,
        fallback,
        controls,
        ..
    } = *meniscus;
    let glass_floor = preferences.glass_opacity.unwrap_or(glass.opacity);
    [
        Translucent {
            key: "glass.tint",
            tint: glass.tint,
            fallback: fallback.glass,
            floor: glass_floor,
            inks: vec![colors.ink_glass, colors.ink_glass_2],
            states: &[ControlState::Resting],
        },
        // Controls are drawn on utility glass, so every enabled state reads.
        Translucent {
            key: "glass.utility_tint",
            tint: glass.utility_tint,
            fallback: fallback.utility,
            floor: glass_floor.stacked(glass.utility_opacity),
            inks: vec![colors.ink_glass, colors.ink],
            states: &ControlState::ENABLED,
        },
        Translucent {
            key: "frost.tint",
            tint: frost.tint,
            fallback: fallback.frost,
            floor: preferences.frost_opacity.unwrap_or(frost.popover_opacity),
            // The OSD pill writes a failure on frost in danger ink.
            inks: vec![colors.ink, colors.ink_2, colors.danger],
            states: &[ControlState::Resting],
        },
        // A selected label is bold accent ink on the hug.
        Translucent {
            key: "controls.selection.tint",
            tint: controls.selection.tint,
            fallback: fallback.frost,
            floor: controls.selection.opacity,
            inks: vec![colors.accent_ink],
            states: &[ControlState::Selected],
        },
        // A tooltip's light text is hardest to read over the lightest
        // backdrop. §2.4 names no solid dark frost, so without transparency
        // the tint itself is the fill.
        Translucent {
            key: "dark_frost.tint",
            tint: dark_frost.tint,
            fallback: dark_frost.tint,
            floor: dark_frost.opacity,
            inks: vec![colors.ink_inverse],
            states: &[ControlState::Resting],
        },
    ]
}

impl Translucent {
    /// The material's text on its tint, for the contrast rule.
    pub fn surface(&self, accent: Color) -> Surface<'_> {
        Surface {
            tint: self.tint,
            inks: &self.inks,
            states: self.states,
            accent,
        }
    }

    /// The fill to draw and the tint opacity in it, after the contrast rule.
    ///
    /// A translucent material rises from its floor until its inks read over
    /// the worst `backdrop`. A solid one is its fallback, with its tint laid
    /// over that fallback only as far as its inks need. The tokens are
    /// validated so that every ink reads on its solid tint, so the search
    /// ends below full opacity unless a wallpaper accent darkens the focused
    /// fill; then the tint is drawn opaque.
    fn resolve(&self, solid: bool, backdrop: Backdrop, accent: Color) -> (Color, Opacity) {
        let surface = self.surface(accent);
        let full = Opacity::from_percent(100);
        if solid {
            let behind = Backdrop::solid(self.fallback);
            let opacity = surface
                .readable_opacity(Opacity::from_percent(0), behind)
                .unwrap_or(full);
            return (self.tint.with_opacity(opacity).over(self.fallback), opacity);
        }
        let opacity = surface
            .readable_opacity(self.floor, backdrop)
            .unwrap_or(full);
        (self.tint.with_opacity(opacity), opacity)
    }
}

// endregion: --- Translucent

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
    fn test_theme_tokens_over_lighter_backdrop_draws_thinner_tints() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let dark = Backdrop::solid(Color::from_rgb(0x10, 0x14, 0x18));
        let light = Backdrop::solid(Color::from_rgb(0xF4, 0xF4, 0xF0));

        // -- Exec
        let (over_dark, over_light) = (tokens.over(dark), tokens.over(light));

        // -- Check
        assert!(over_light.opacity.glass < over_dark.opacity.glass);
        assert!(over_light.opacity.frost < over_dark.opacity.frost);
        // The floors still hold: the tokens' 52% glass and 54% frost.
        assert_eq!(over_light.opacity.glass.percent(), 52);
        assert_eq!(
            over_light.opacity.frost,
            tokens.meniscus().frost.popover_opacity
        );
        for (tokens, behind) in [(&over_dark, dark), (&over_light, light)] {
            let shown = tokens.ambient.background.over(behind.darkest);
            for ink in [tokens.colors.ink_glass, tokens.colors.ink_glass_2] {
                assert!(ink.contrast_ratio(shown) >= MIN_TEXT_CONTRAST);
            }
            // The inks are the designed ones over any backdrop.
            assert_eq!(
                tokens.colors.ink_glass_2,
                Tokens::default().colors.ink_glass_2
            );
        }

        Ok(())
    }

    #[test]
    fn test_theme_tokens_over_keeps_the_opacity_setting_as_a_floor() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::new(
            Meniscus::default(),
            Preferences {
                glass_opacity: Some(Opacity::from_percent(80)),
                ..Preferences::default()
            },
        );

        // -- Exec
        let over_white = tokens.over(Backdrop::solid(Color::white()));

        // -- Check
        assert_eq!(over_white.opacity.glass.percent(), 80);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_over_solid_preferences_ignore_the_backdrop() -> Result<()> {
        // -- Setup & Fixtures
        let white = Backdrop::solid(Color::white());

        // -- Exec & Check
        for preferences in [
            Preferences {
                reduced_transparency: true,
                ..Preferences::default()
            },
            Preferences {
                high_contrast: true,
                ..Preferences::default()
            },
        ] {
            let tokens = Tokens::new(Meniscus::default(), preferences);
            let over_white = tokens.over(white);
            assert_eq!(over_white.ambient.background, tokens.ambient.background);
            assert_eq!(over_white.frost.background, tokens.frost.background);
            assert_eq!(over_white.ambient.background.alpha, 255);
        }

        Ok(())
    }

    #[test]
    fn test_theme_tokens_translucents_frost_keeps_the_danger_ink_readable_over_black() -> Result<()>
    {
        // -- Setup & Fixtures
        let tokens = Tokens::default();

        // -- Exec
        let frost = tokens.frost.background.over(Color::black());

        // -- Check
        // The OSD pill writes a failure on frost in danger ink.
        assert!(tokens.colors.danger.contrast_ratio(frost) >= MIN_TEXT_CONTRAST);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_default_dark_frost_keeps_its_light_text_readable_over_white() -> Result<()>
    {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        // The designed 90% already reads over white, the worst backdrop for
        // light text, so the tint is not raised. The radius is the chip's.
        let dark_frost = tokens.dark_frost;
        assert_eq!(dark_frost.background, Color::new(0x2E, 0x34, 0x36, 230));
        assert_eq!(dark_frost.text, Color::white());
        assert_eq!(dark_frost.radius, 8.);
        let over = |behind: Color| {
            dark_frost
                .text
                .contrast_ratio(dark_frost.background.over(behind))
        };
        assert!(over(Color::white()) >= 9.3, "{}", over(Color::white()));
        assert!(over(Color::black()) > over(Color::white()));

        Ok(())
    }

    #[test]
    fn test_theme_tokens_new_thin_dark_frost_rises_until_its_text_reads_over_white() -> Result<()> {
        // -- Setup & Fixtures
        let mut meniscus = Meniscus::default();
        meniscus.dark_frost.opacity = Opacity::from_percent(30);

        // -- Exec
        let tokens = Tokens::new(meniscus, Preferences::default());
        let solid = Tokens::new(
            meniscus,
            Preferences {
                reduced_transparency: true,
                ..Preferences::default()
            },
        );

        // -- Check
        let fill = tokens.dark_frost.background;
        assert!(fill.alpha > Opacity::from_percent(30).alpha());
        assert!(fill.alpha < 255);
        assert!(
            tokens
                .dark_frost
                .text
                .contrast_ratio(fill.over(Color::white()))
                >= MIN_TEXT_CONTRAST
        );
        // Without transparency the tint itself is the fill.
        assert_eq!(solid.dark_frost.background, meniscus.dark_frost.tint);

        Ok(())
    }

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
    fn test_theme_tokens_default_keeps_the_designed_colours_and_edges() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        assert_eq!(tokens.droplet.shape, Shape::Pill);
        assert_eq!(tokens.ambient.text, Color::from_rgb(0x4B, 0x50, 0x52));
        assert_eq!(tokens.frost.text, Color::from_rgb(0x2E, 0x34, 0x36));
        assert_eq!(tokens.paper.border, Some(Color::new(0, 0, 0, 20)));
        assert_eq!(
            tokens.droplet.border,
            Some(Color::new(0x1A, 0x5F, 0xB4, 31))
        );
        assert_eq!(tokens.hairline, Color::new(0, 0, 0, 26));

        Ok(())
    }

    #[test]
    fn test_theme_tokens_default_raises_translucent_tints_until_their_inks_read() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        // The tints keep their colours and only gain opacity: glass for
        // #6E7274, frost for #656769, both over a black backdrop.
        assert_eq!(tokens.opacity.glass.percent(), 99);
        assert_eq!(tokens.opacity.frost.percent(), 93);
        let tint = |color: Color| Color {
            alpha: 255,
            ..color
        };
        assert_eq!(
            tint(tokens.ambient.background),
            Color::from_rgb(0xFA, 0xFA, 0xF9)
        );
        assert_eq!(
            tint(tokens.frost.background),
            Color::from_rgb(0xF2, 0xF7, 0xFC)
        );
        for (fill, inks) in [
            (
                tokens.ambient.background,
                [tokens.colors.ink_glass, tokens.colors.ink_glass_2],
            ),
            (
                tokens.frost.background,
                [tokens.colors.ink, tokens.colors.ink_2],
            ),
        ] {
            for ink in inks {
                assert!(ink.contrast_ratio(fill.over(Color::black())) >= MIN_TEXT_CONTRAST);
            }
        }

        Ok(())
    }

    #[test]
    fn test_theme_tokens_default_utility_text_reads_in_every_enabled_state() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        for state in ControlState::ENABLED {
            let fill = state.fill(tokens.utility.background, tokens.accent);
            let shown = fill.over(Color::black());
            assert!(
                tokens.utility.text.contrast_ratio(shown) >= MIN_TEXT_CONTRAST,
                "{state:?}"
            );
        }

        Ok(())
    }

    #[test]
    fn test_theme_tokens_set_preferences_opacity_setting_is_a_floor_contrast_may_raise()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();

        // -- Exec & Check
        // Below what the text needs, the setting is raised.
        tokens.set_preferences(Preferences {
            glass_opacity: Some(Opacity::from_percent(20)),
            frost_opacity: Some(Opacity::from_percent(20)),
            ..Preferences::default()
        });
        assert_eq!(tokens.opacity, Tokens::default().opacity);
        // Above it, the setting holds.
        tokens.set_preferences(Preferences {
            frost_opacity: Some(Opacity::from_percent(97)),
            ..Preferences::default()
        });
        assert_eq!(tokens.opacity.frost.percent(), 97);
        assert_eq!(
            tokens.frost.background.alpha,
            Opacity::from_percent(97).alpha()
        );

        Ok(())
    }

    #[test]
    fn test_theme_tokens_set_preferences_reduced_transparency_lifts_the_solid_fallback()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();

        // -- Exec
        tokens.set_preferences(Preferences {
            reduced_transparency: true,
            ..Preferences::default()
        });

        // -- Check
        // Solid frost already reads, so it is the plain fallback. Solid
        // glass reads #6E7274 at only 4.18:1, so its tint lifts it.
        assert_eq!(tokens.frost.background, tokens.fallbacks.frost);
        assert_eq!(tokens.ambient.background.alpha, 255);
        assert_ne!(tokens.ambient.background, tokens.fallbacks.glass);
        assert!(
            tokens
                .colors
                .ink_glass_2
                .contrast_ratio(tokens.ambient.background)
                >= MIN_TEXT_CONTRAST
        );

        Ok(())
    }

    #[test]
    fn test_theme_tokens_set_preferences_min_corner_radius_sets_the_concentric_minimum()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();

        // -- Exec
        tokens.set_preferences(Preferences {
            min_corner_radius: Some(9),
            ..Preferences::default()
        });

        // -- Check
        assert_eq!(tokens.radii.minimum, 9.);
        assert_eq!(tokens.inset_radius(), 9.);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_new_lighter_backdrop_needs_less_tint() -> Result<()> {
        // -- Setup & Fixtures
        let mut meniscus = Meniscus::default();
        meniscus.contrast.darkest = Color::from_rgb(0x80, 0x80, 0x80);

        // -- Exec
        let tokens = Tokens::new(meniscus, Preferences::default());

        // -- Check
        // A user who knows nothing darker than mid grey sits behind the
        // shell gets lighter glass, still readable over that grey.
        let default = Tokens::default();
        assert!(tokens.opacity.glass < default.opacity.glass);
        assert!(tokens.opacity.frost < default.opacity.frost);
        let shown = tokens.ambient.background.over(meniscus.contrast.darkest);
        assert!(tokens.colors.ink_glass_2.contrast_ratio(shown) >= MIN_TEXT_CONTRAST);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_new_see_through_never_takes_more_tint_than_frost() -> Result<()> {
        // -- Setup & Fixtures
        // Over a white backdrop frost needs no lift, so it stays at the
        // user's 10%, below the see-through token.
        let mut meniscus = Meniscus::default();
        meniscus.contrast.darkest = Color::white();
        let preferences = Preferences {
            frost_opacity: Some(Opacity::from_percent(10)),
            ..Preferences::default()
        };

        // -- Exec
        let tokens = Tokens::new(meniscus, preferences);

        // -- Check
        assert_eq!(tokens.opacity.frost.percent(), 10);
        assert!(tokens.opacity.frost < meniscus.frost.see_through_opacity);
        assert_eq!(tokens.see_through, tokens.frost.background);
        let default = Tokens::default();
        assert_eq!(
            default.see_through.alpha,
            meniscus.frost.see_through_opacity.alpha()
        );

        Ok(())
    }

    #[test]
    fn test_theme_tokens_inset_radius_inside_a_frost_panel_takes_the_minimum() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        // 14 px container less 16 px padding leaves nothing, so 6 px holds.
        assert_eq!(tokens.inset_radius(), 6.);
        assert_eq!(tokens.inset_radius(), tokens.radii.minimum);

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

    #[test]
    fn test_theme_tokens_default_selection_is_the_hug_and_its_ink_reads_on_frost() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        // Section 6.3, study 5: white 82%, an accent border at 38%, and the
        // accent ink.
        let SelectionToken { fill, border, text } = tokens.selection;
        assert_eq!(fill, Color::white().with_opacity(Opacity::from_percent(82)));
        assert_eq!(
            border,
            tokens.accent.with_opacity(Opacity::from_percent(38))
        );
        assert_eq!(text, tokens.accent_ink);
        for behind in [Color::black(), Color::white()] {
            let shown = fill.over(tokens.frost.background.over(behind));
            assert!(text.contrast_ratio(shown) >= MIN_TEXT_CONTRAST);
        }

        Ok(())
    }

    #[test]
    fn test_theme_tokens_set_wallpaper_accent_keeps_the_selection_ink_readable() -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();

        // -- Exec & Check
        for accent in [
            Color::from_rgb(250, 240, 20),
            Color::from_rgb(200, 100, 50),
            Color::from_rgb(20, 20, 30),
        ] {
            tokens.set_wallpaper_accent(Some(accent));
            let SelectionToken { fill, border, text } = tokens.selection;
            assert_eq!(text, tokens.accent_ink);
            assert_eq!(
                Color {
                    alpha: 255,
                    ..border
                },
                accent
            );
            for behind in [Color::black(), Color::white()] {
                let shown = fill.over(tokens.frost.background.over(behind));
                assert!(text.contrast_ratio(shown) >= MIN_TEXT_CONTRAST, "{accent}");
            }
        }

        Ok(())
    }

    #[test]
    fn test_theme_tokens_set_preferences_solid_frost_draws_a_solid_selection() -> Result<()> {
        // -- Setup & Fixtures
        let mut tokens = Tokens::default();
        assert!(tokens.selection.fill.alpha < 255);

        // -- Exec
        tokens.set_preferences(Preferences {
            reduced_transparency: true,
            ..Preferences::default()
        });

        // -- Check
        assert_eq!(tokens.selection.fill.alpha, 255);
        assert_ne!(tokens.selection.fill, tokens.frost.background);
        assert!(tokens.selection.text.contrast_ratio(tokens.selection.fill) >= MIN_TEXT_CONTRAST);

        Ok(())
    }

    #[test]
    fn test_theme_tokens_default_focus_ring_is_the_accent_at_60_with_a_gap() -> Result<()> {
        // -- Exec
        let tokens = Tokens::default();

        // -- Check
        // Section 8: a 2 px accent ring at 60% with a 3 px gap.
        let FocusToken {
            color,
            ring,
            width,
            gap,
        } = tokens.focus;
        assert_eq!(color, tokens.accent);
        assert_eq!(ring, tokens.accent.with_opacity(Opacity::from_percent(60)));
        assert_eq!((width, gap), (2., 3.));

        Ok(())
    }

    #[test]
    fn test_theme_tokens_control_state_fill_moves_each_state_its_own_way() -> Result<()> {
        // -- Setup & Fixtures
        let resting = Color::from_rgb(0xEC, 0xEE, 0xF2).with_opacity(Opacity::from_percent(65));
        let accent = Color::from_rgb(0x35, 0x84, 0xE4);
        let fill = |state: ControlState| state.fill(resting, accent);
        let shown = |state: ControlState| fill(state).over(Color::black()).luminance();

        // -- Exec & Check
        // Each state is judged as drawn over a dark backdrop: hovering mixes
        // in white and adds opacity, so the drawn fill is lighter.
        assert_eq!(fill(ControlState::Resting), resting);
        assert!(shown(ControlState::Hovered) > shown(ControlState::Resting));
        assert!(shown(ControlState::Pressed) < shown(ControlState::Resting));
        assert!(fill(ControlState::Focused).blue > fill(ControlState::Focused).red);
        assert!(shown(ControlState::Disabled) > shown(ControlState::Hovered));

        Ok(())
    }
}

// endregion: --- Tests
