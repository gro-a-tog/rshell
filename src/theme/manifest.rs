//! `tokens.toml`: partial, validated overrides of the built-in Meniscus tokens.
//!
//! The file lives next to `shell.json`. Every key is optional. A key that is
//! present replaces that one built-in value, and everything else keeps its
//! [`Meniscus::default`] value. Parsing rejects unknown keys and malformed
//! values, and validation rejects a token set that breaks the design
//! language's rules. Every error names the key it is about.
//!
//! Value forms: colours are `"#RRGGBB"` or `"#RRGGBBAA"`, opacities are whole
//! percent (`52`), lengths are px (`14` or `1.5`), durations are whole
//! milliseconds (`260`), curves are `[x1, y1, x2, y2]`, and springs are
//! `{ omega = 13.0, damping = 5.5 }`.

use derive_more::{Display, From};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use toml::{Table, Value};

use crate::theme::color::{Color, MIN_TEXT_CONTRAST, Opacity};
use crate::theme::meniscus::{
    Caustic, Contrast, Controls, DarkFrost, Droplet, DropletFocus, DropletLabel, DropletSizes,
    Fallbacks, FocusRing, Frost, Glass, Glint, Gradient, InputFocus, Meniscus, Nub, Osd, Palette,
    Paper, Pressed, Radii, Refraction, Rim, RimLight, Segmented, Selection, Shadow, ShadowLayer,
    Sheen, Spacing, Toggle, Tooltip,
};
use crate::theme::motion::{
    CubicBezier, DockMotion, DragMotion, MarqueeMotion, Motion, Overshoot, PopoverMotion, Spring,
    TooltipMotion,
};
use crate::theme::preferences::Preferences;
use crate::theme::tokens::translucents;

pub type Result<T> = core::result::Result<T, Error>;

/// A `tokens.toml` that cannot be used. The built-in tokens apply instead.
#[derive(Debug, Display, From)]
pub enum Error {
    #[display("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },

    #[display("tokens.toml is not valid TOML: {_0}")]
    #[from]
    Syntax(toml::de::Error),

    #[display("tokens.toml has no token `{_0}`")]
    UnknownKey(String),

    #[display("token `{key}` must be {expected}")]
    WrongType { key: String, expected: &'static str },

    #[display("token `{key}`: {reason}")]
    InvalidValue { key: String, reason: String },

    #[display("`{ink}` reads at {ratio:.2}:1 on `{surface}`, below the {needed}:1 it needs")]
    LowContrast {
        ink: &'static str,
        surface: &'static str,
        ratio: f64,
        needed: f64,
    },

    #[display(
        "the text on `{tint}` reads at {ratio:.2}:1 even at full opacity, below the 4.5:1 it needs"
    )]
    Unreadable { tint: &'static str, ratio: f64 },

    #[display("token `{lesser}` must not exceed token `{greater}`")]
    OutOfOrder {
        lesser: &'static str,
        greater: &'static str,
    },

    #[display("token `{key}`: {rule}")]
    BrokenRule {
        key: &'static str,
        rule: &'static str,
    },
}

impl std::error::Error for Error {}

/// The path of `tokens.toml`, next to `shell.json`.
pub fn path() -> PathBuf {
    crate::services::wallpaper::config_dir().join("tokens.toml")
}

/// Load `tokens.toml` from the config directory.
pub fn load() -> Result<Meniscus> {
    load_from_path(&path())
}

/// Load a token manifest. A missing file gives the built-in tokens.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
pub fn load_from_path(path: &Path) -> Result<Meniscus> {
    match fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Meniscus::default()),
        Err(source) => Err(Error::Read {
            path: path.to_owned(),
            source,
        }),
    }
}

/// Apply a manifest's overrides to the built-in tokens and validate the result.
pub fn parse(text: &str) -> Result<Meniscus> {
    let table: Table = text.parse()?;
    let mut tokens = Meniscus::default();
    tokens.apply("", &Value::Table(table))?;
    validate(&tokens)?;
    Ok(tokens)
}

/// Check the rules the design language sets between tokens.
pub fn validate(tokens: &Meniscus) -> Result<()> {
    validate_colors(tokens)?;
    validate_materials(tokens)?;
    validate_rims(tokens)?;
    validate_shadows(tokens)?;
    validate_droplet(&tokens.droplet)?;
    validate_scales(tokens)?;
    validate_controls(&tokens.controls)?;
    validate_motion(&tokens.motion)
}

// region:    --- Overrides

/// A token group that a manifest table can partly override.
trait Override {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()>;
}

impl Override for Meniscus {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| match name {
            "colors" => self.colors.apply(key, value),
            "glass" => self.glass.apply(key, value),
            "paper" => self.paper.apply(key, value),
            "frost" => self.frost.apply(key, value),
            "dark_frost" => self.dark_frost.apply(key, value),
            "osd" => self.osd.apply(key, value),
            "tooltip" => self.tooltip.apply(key, value),
            "droplet" => self.droplet.apply(key, value),
            "fallback" => self.fallback.apply(key, value),
            "radii" => self.radii.apply(key, value),
            "spacing" => self.spacing.apply(key, value),
            "controls" => self.controls.apply(key, value),
            "motion" => self.motion.apply(key, value),
            "contrast" => self.contrast.apply(key, value),
            _ => Err(Error::UnknownKey(key.to_owned())),
        })
    }
}

impl Override for Palette {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "paper" => &mut self.paper,
                "paper_tab" => &mut self.paper_tab,
                "paper_empty" => &mut self.paper_empty,
                "ink" => &mut self.ink,
                "ink_2" => &mut self.ink_2,
                "ink_3" => &mut self.ink_3,
                "ink_glass" => &mut self.ink_glass,
                "ink_glass_2" => &mut self.ink_glass_2,
                "ink_inverse" => &mut self.ink_inverse,
                "accent" => &mut self.accent,
                "accent_ink" => &mut self.accent_ink,
                "selection" => &mut self.selection,
                "current_line" => &mut self.current_line,
                "danger" => &mut self.danger,
                "danger_wash" => &mut self.danger_wash,
                "success" => &mut self.success,
                "warning" => &mut self.warning,
                "terminal" => &mut self.terminal,
                "terminal_text" => &mut self.terminal_text,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = solid_color(key, value)?;
            Ok(())
        })
    }
}

impl Override for Glass {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "tint" => self.tint = solid_color(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                "utility_tint" => self.utility_tint = solid_color(key, value)?,
                "utility_opacity" => self.utility_opacity = opacity(key, value)?,
                "rim" => self.rim.apply(key, value)?,
                "edge" => self.edge.apply(key, value)?,
                "hairline" => self.hairline = color(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Paper {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "edge" => self.edge = color(key, value)?,
                "shadow" => self.shadow.apply(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Frost {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "tint" => self.tint = solid_color(key, value)?,
                "menu_opacity" => self.menu_opacity = opacity(key, value)?,
                "popover_opacity" => self.popover_opacity = opacity(key, value)?,
                "see_through_opacity" => self.see_through_opacity = opacity(key, value)?,
                "rim" => self.rim.apply(key, value)?,
                "shadow" => self.shadow.apply(key, value)?,
                "nub" => self.nub.apply(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Nub {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "width" => &mut self.width,
                "height" => &mut self.height,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = length(key, value)?;
            Ok(())
        })
    }
}

impl Override for DarkFrost {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "tint" => self.tint = solid_color(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                "rim" => self.rim.apply(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Droplet {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "body" => self.body = solid_color(key, value)?,
                "underlay" => self.underlay = opacity(key, value)?,
                "gradient" => self.gradient.apply(key, value)?,
                "hover_gradient" => self.hover_gradient.apply(key, value)?,
                "wash" => self.wash = opacity(key, value)?,
                "tone_wash" => self.tone_wash = opacity(key, value)?,
                "hover_wash_scale" => self.hover_wash_scale = length(key, value)?,
                "sheen" => self.sheen.apply(key, value)?,
                "glint" => self.glint.apply(key, value)?,
                "caustic" => self.caustic.apply(key, value)?,
                "rim_light" => self.rim_light.apply(key, value)?,
                "refraction" => self.refraction.apply(key, value)?,
                "shadow" => self.shadow.apply(key, value)?,
                "pressed" => self.pressed.apply(key, value)?,
                "disabled" => self.disabled = opacity(key, value)?,
                "focus" => self.focus.apply(key, value)?,
                "sizes" => self.sizes.apply(key, value)?,
                "label" => self.label.apply(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Gradient {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "top" => &mut self.top,
                "bottom" => &mut self.bottom,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = opacity(key, value)?;
            Ok(())
        })
    }
}

impl Override for Sheen {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "inset" => self.inset = length(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                "hover" => self.hover = opacity(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Glint {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "x" => self.x = fraction(key, value)?,
                "y" => self.y = fraction(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                "rotation" => self.rotation = number(key, value)?,
                "hover_scale" => self.hover_scale = length(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Caustic {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "offset" => self.offset = length(key, value)?,
                "width" => self.width = length(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for RimLight {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "width" => self.width = length(key, value)?,
                "top" => self.top = opacity(key, value)?,
                "bottom" => self.bottom = opacity(key, value)?,
                "hairline" => self.hairline = color(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Refraction {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "inset" => self.inset = length(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Pressed {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "width" => self.width = length(key, value)?,
                "height" => self.height = length(key, value)?,
                "wash_scale" => self.wash_scale = length(key, value)?,
                "glint_x" => self.glint_x = number(key, value)?,
                "glint_y" => self.glint_y = number(key, value)?,
                "shadow" => self.shadow.apply(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for DropletSizes {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "large" => &mut self.large,
                "medium" => &mut self.medium,
                "small" => &mut self.small,
                "pill_min_width" => &mut self.pill_min_width,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = length(key, value)?;
            Ok(())
        })
    }
}

impl Override for DropletFocus {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| match name {
            "ring" => self.ring.apply(key, value),
            "halo" => self.halo.apply(key, value),
            _ => Err(Error::UnknownKey(key.to_owned())),
        })
    }
}

impl Override for DropletLabel {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "size" => &mut self.size,
                "icon" => &mut self.icon,
                "gap" => &mut self.gap,
                "spinner" => &mut self.spinner,
                "spinner_stroke" => &mut self.spinner_stroke,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = length(key, value)?;
            Ok(())
        })
    }
}

impl Override for Contrast {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "darkest" => &mut self.darkest,
                "lightest" => &mut self.lightest,
                "measure_wallpaper" => {
                    self.measure_wallpaper = switch(key, value)?;
                    return Ok(());
                }
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = solid_color(key, value)?;
            Ok(())
        })
    }
}

impl Override for Fallbacks {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "glass" => &mut self.glass,
                "utility" => &mut self.utility,
                "frost" => &mut self.frost,
                "edge" => &mut self.edge,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = solid_color(key, value)?;
            Ok(())
        })
    }
}

impl Override for Rim {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "light" => &mut self.light,
                "dark" => &mut self.dark,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = color(key, value)?;
            Ok(())
        })
    }
}

impl Override for Shadow {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| match name {
            "key" => self.key.apply(key, value),
            "contact" => self.contact.apply(key, value),
            _ => Err(Error::UnknownKey(key.to_owned())),
        })
    }
}

impl Override for ShadowLayer {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "sigma" => self.sigma = length(key, value)?,
                "y" => self.y = number(key, value)?,
                "color" => self.color = color(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Radii {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "chip" => &mut self.chip,
                "button" => &mut self.button,
                "field" => &mut self.field,
                "group" => &mut self.group,
                "container" => &mut self.container,
                "minimum" => &mut self.minimum,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = length(key, value)?;
            Ok(())
        })
    }
}

impl Override for Osd {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "height" => &mut self.height,
                "gap" => &mut self.gap,
                "padding" => &mut self.padding,
                "icon_gap" => &mut self.icon_gap,
                "max_width" => &mut self.max_width,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = length(key, value)?;
            Ok(())
        })
    }
}

impl Override for Tooltip {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "height" => &mut self.height,
                "gap" => &mut self.gap,
                "padding" => &mut self.padding,
                "max_width" => &mut self.max_width,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = length(key, value)?;
            Ok(())
        })
    }
}

impl Override for Spacing {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "scale" => {
                    let steps = array(key, value)?;
                    self.scale = steps
                        .iter()
                        .map(|step| length(key, step))
                        .collect::<Result<Vec<_>>>()?
                        .try_into()
                        .map_err(|steps: Vec<f32>| Error::InvalidValue {
                            key: key.to_owned(),
                            reason: format!("needs 8 steps, got {}", steps.len()),
                        })?;
                }
                "panel_padding" => self.panel_padding = length(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Controls {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "target" => self.target = length(key, value)?,
                "selection" => self.selection.apply(key, value)?,
                "focus" => self.focus.apply(key, value)?,
                "input_focus" => self.input_focus.apply(key, value)?,
                "toggle" => self.toggle.apply(key, value)?,
                "segmented" => self.segmented.apply(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Selection {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "tint" => self.tint = solid_color(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                "border" => self.border = opacity(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for FocusRing {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "width" => self.width = length(key, value)?,
                "gap" => self.gap = length(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for InputFocus {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "width" => self.width = length(key, value)?,
                "opacity" => self.opacity = opacity(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Toggle {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "width" => self.width = length(key, value)?,
                "height" => self.height = length(key, value)?,
                "inset" => self.inset = length(key, value)?,
                "off" => self.off = color(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Segmented {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "padding" => self.padding = length(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Motion {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "micro" => self.durations.micro = millis(key, value)?,
                "small" => self.durations.small = millis(key, value)?,
                "medium" => self.durations.medium = millis(key, value)?,
                "large" => self.durations.large = millis(key, value)?,
                "hero" => self.durations.hero = millis(key, value)?,
                "reduced" => self.reduced = millis(key, value)?,
                "ease_in_out" => self.ease_in_out = bezier(key, value)?,
                "ease_out" => self.ease_out = bezier(key, value)?,
                "overshoot" => self.overshoot = overshoot(key, value)?,
                "overshoot_soft" => self.overshoot_soft = overshoot(key, value)?,
                "press_spring" => self.press_spring.apply(key, value)?,
                "popover" => self.popover.apply(key, value)?,
                "drag" => self.drag.apply(key, value)?,
                "dock" => self.dock.apply(key, value)?,
                "tooltip_delay" => self.tooltip_delay = millis(key, value)?,
                "tooltip" => self.tooltip.apply(key, value)?,
                "marquee" => self.marquee.apply(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for Spring {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        let (mut omega, mut damping) = (self.omega, self.damping);
        each(key, value, |name, key, value| {
            match name {
                "omega" => omega = number(key, value)?,
                "damping" => damping = number(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })?;
        *self = Spring::new(omega, damping).map_err(|error| invalid(key, error))?;
        Ok(())
    }
}

impl Override for PopoverMotion {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "open" => self.open = millis(key, value)?,
                "close" => self.close = millis(key, value)?,
                "seed" => self.seed = length(key, value)?,
                "trigger_spring" => self.trigger_spring.apply(key, value)?,
                "page_blob_opacity" => self.page_blob_opacity = opacity(key, value)?,
                "page_fade_end" => self.page_fade_end = fraction(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for DragMotion {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "slide" => self.slide = millis(key, value)?,
                "settle" => self.settle = millis(key, value)?,
                "spring" => self.spring.apply(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for DockMotion {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            let slot = match name {
                "reveal_delay" => &mut self.reveal_delay,
                "hide_delay" => &mut self.hide_delay,
                "enter_timeout" => &mut self.enter_timeout,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            };
            *slot = millis(key, value)?;
            Ok(())
        })
    }
}

impl Override for TooltipMotion {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "fade" => self.fade = millis(key, value)?,
                "rise" => self.rise = length(key, value)?,
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

impl Override for MarqueeMotion {
    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        each(key, value, |name, key, value| {
            match name {
                "pause" => self.pause = millis(key, value)?,
                "speed" => {
                    let speed = number(key, value)?;
                    if speed <= 0. {
                        return Err(invalid(key, "must be above 0 px per second"));
                    }
                    self.speed = speed;
                }
                _ => return Err(Error::UnknownKey(key.to_owned())),
            }
            Ok(())
        })
    }
}

// endregion: --- Overrides

// region:    --- Validation

fn validate_colors(tokens: &Meniscus) -> Result<()> {
    let colors = &tokens.colors;
    let paper = ("colors.paper", colors.paper);
    let ink = ("colors.ink", colors.ink);
    let ink_2 = ("colors.ink_2", colors.ink_2);
    let accent_ink = ("colors.accent_ink", colors.accent_ink);
    let glass = ("glass.tint", tokens.glass.tint);
    let utility = ("glass.utility_tint", tokens.glass.utility_tint);
    let frost = ("frost.tint", tokens.frost.tint);

    // Text and the surfaces it must read on. A material's inks must read on
    // its solid tint, or no opacity could make them readable.
    let text = [
        (ink, paper),
        (ink, ("colors.paper_tab", colors.paper_tab)),
        (ink, ("colors.paper_empty", colors.paper_empty)),
        (ink, ("colors.current_line", colors.current_line)),
        (ink_2, paper),
        (accent_ink, paper),
        (accent_ink, ("colors.selection", colors.selection)),
        (accent_ink, ("droplet.body", tokens.droplet.body)),
        (("colors.danger", colors.danger), paper),
        (
            ("colors.danger", colors.danger),
            ("colors.danger_wash", colors.danger_wash),
        ),
        (("colors.success", colors.success), paper),
        (("colors.warning", colors.warning), paper),
        (
            ("colors.terminal_text", colors.terminal_text),
            ("colors.terminal", colors.terminal),
        ),
        (("colors.ink_glass", colors.ink_glass), glass),
        (("colors.ink_glass_2", colors.ink_glass_2), glass),
        (accent_ink, glass),
        (("colors.ink_glass", colors.ink_glass), utility),
        (ink, utility),
        (ink_2, utility),
        (accent_ink, utility),
        (ink, frost),
        (ink_2, frost),
        (accent_ink, frost),
        // Dark frost carries light text over the brightest backdrop, white.
        (
            ("colors.ink_inverse", colors.ink_inverse),
            (
                "dark_frost.opacity",
                tokens
                    .dark_frost
                    .tint
                    .with_opacity(tokens.dark_frost.opacity)
                    .over(Color::white()),
            ),
        ),
    ];
    // Marks that must stand out at 3:1: the accent of focus rings and fills,
    // and the high-contrast edge.
    let marks = [
        (("colors.accent", colors.accent), paper),
        (
            ("fallback.edge", tokens.fallback.edge),
            ("fallback.glass", tokens.fallback.glass),
        ),
    ];
    let pairs = text
        .into_iter()
        .map(|pair| (pair, MIN_TEXT_CONTRAST))
        .chain(marks.into_iter().map(|pair| (pair, MIN_MARK_CONTRAST)));
    for (((ink, ink_color), (surface, surface_color)), needed) in pairs {
        let ratio = ink_color.contrast_ratio(surface_color);
        if ratio < needed {
            return Err(Error::LowContrast {
                ink,
                surface,
                ratio,
                needed,
            });
        }
    }

    let lighter = |above: Color, below: Color| below.luminance() > above.luminance();
    let hierarchy = [
        ("colors.ink_2", lighter(colors.ink, colors.ink_2)),
        ("colors.ink_3", lighter(colors.ink_2, colors.ink_3)),
        (
            "colors.ink_glass_2",
            lighter(colors.ink_glass, colors.ink_glass_2),
        ),
    ];
    for (key, holds) in hierarchy {
        if !holds {
            return Err(Error::BrokenRule {
                key,
                rule: "each lesser ink must be lighter than the ink above it",
            });
        }
    }
    Ok(())
}

/// Each translucent material's inks must read on its tint at full opacity in
/// every state it is drawn in, or no opacity could make them readable.
fn validate_materials(tokens: &Meniscus) -> Result<()> {
    let backdrop = tokens.contrast.backdrop();
    if backdrop.darkest.luminance() > backdrop.lightest.luminance() {
        return Err(Error::BrokenRule {
            key: "contrast.darkest",
            rule: "the darkest backdrop must not be lighter than the lightest",
        });
    }
    let full = Opacity::from_percent(100);
    for material in translucents(tokens, Preferences::default()) {
        let ratio = material
            .surface(tokens.colors.accent)
            .worst_ratio(full, backdrop);
        if ratio < MIN_TEXT_CONTRAST {
            return Err(Error::Unreadable {
                tint: material.key,
                ratio,
            });
        }
    }
    Ok(())
}

fn validate_rims(tokens: &Meniscus) -> Result<()> {
    let rims = [
        ("glass.rim", tokens.glass.rim),
        ("glass.edge", tokens.glass.edge),
        ("frost.rim", tokens.frost.rim),
        ("dark_frost.rim", tokens.dark_frost.rim),
    ];
    for (key, rim) in rims {
        if rim.light.luminance() <= rim.dark.luminance() {
            return Err(Error::BrokenRule {
                key,
                rule: "the light line must be lighter than the dark line",
            });
        }
    }
    Ok(())
}

fn validate_shadows(tokens: &Meniscus) -> Result<()> {
    let (droplet, paper, frost) = (
        tokens.droplet.shadow,
        tokens.paper.shadow,
        tokens.frost.shadow,
    );
    for (key, shadow) in [
        ("droplet.shadow", droplet),
        ("paper.shadow", paper),
        ("frost.shadow", frost),
    ] {
        if shadow.contact.sigma > shadow.key.sigma || shadow.contact.y > shadow.key.y {
            return Err(Error::BrokenRule {
                key,
                rule: "the contact layer must be tighter than the key layer",
            });
        }
        if shadow.key.color.alpha == 255 || shadow.contact.color.alpha == 255 {
            return Err(Error::BrokenRule {
                key,
                rule: "a shadow layer must be translucent",
            });
        }
    }
    // Depth runs droplet, paper, frost, and frost casts the largest shadow. §5.3
    ordered([
        ("droplet.shadow.key.y", droplet.key.y),
        ("paper.shadow.key.y", paper.key.y),
        ("frost.shadow.key.y", frost.key.y),
    ])
}

/// The droplet's rules from section 4: light falls from the top-left, its
/// highlights let the body show through, hover brightens it, and a press
/// squashes it.
fn validate_droplet(droplet: &Droplet) -> Result<()> {
    let Droplet {
        underlay,
        gradient,
        hover_gradient,
        wash,
        tone_wash,
        hover_wash_scale,
        sheen,
        glint,
        caustic,
        rim_light,
        refraction,
        shadow,
        pressed,
        disabled,
        focus,
        sizes,
        label,
        ..
    } = *droplet;
    // Section 4.2: focus is two rings that stand off the droplet, the softer
    // one outside the other.
    for (key, shown) in [
        ("droplet.focus.ring.width", focus.ring.width > 0.),
        ("droplet.focus.ring.gap", focus.ring.gap > 0.),
        (
            "droplet.focus.ring.opacity",
            focus.ring.opacity.percent() > 0,
        ),
        ("droplet.focus.halo.width", focus.halo.width > 0.),
        (
            "droplet.focus.halo.opacity",
            focus.halo.opacity.percent() > 0,
        ),
    ] {
        if !shown {
            return Err(Error::BrokenRule {
                key,
                rule: "the signal must show, so it must be above 0",
            });
        }
    }
    if focus.halo.gap < focus.ring.gap + focus.ring.width {
        return Err(Error::BrokenRule {
            key: "droplet.focus.halo.gap",
            rule: "the softer ring must clear the ring inside it",
        });
    }
    ordered([
        ("droplet.focus.halo.opacity", focus.halo.opacity),
        ("droplet.focus.ring.opacity", focus.ring.opacity),
    ])?;
    let highlights = [
        ("droplet.underlay", underlay),
        ("droplet.gradient.top", gradient.top),
        ("droplet.hover_gradient.top", hover_gradient.top),
        ("droplet.sheen.hover", sheen.hover),
        ("droplet.glint.opacity", glint.opacity),
        ("droplet.caustic.opacity", caustic.opacity),
        ("droplet.rim_light.top", rim_light.top),
        ("droplet.disabled", disabled),
    ];
    for (key, opacity) in highlights {
        if opacity.percent() == 100 {
            return Err(Error::BrokenRule {
                key,
                rule: "the body must show through, so this must be below 100%",
            });
        }
    }
    if rim_light.hairline.alpha == 255 || pressed.shadow.color.alpha == 255 {
        return Err(Error::BrokenRule {
            key: "droplet.rim_light.hairline",
            rule: "a hairline or shadow must be translucent",
        });
    }
    // Light falls from the top: the body and the rim fade downward.
    ordered([
        ("droplet.gradient.bottom", gradient.bottom),
        ("droplet.gradient.top", gradient.top),
    ])?;
    ordered([
        ("droplet.hover_gradient.bottom", hover_gradient.bottom),
        ("droplet.hover_gradient.top", hover_gradient.top),
    ])?;
    ordered([
        ("droplet.rim_light.bottom", rim_light.bottom),
        ("droplet.rim_light.top", rim_light.top),
    ])?;
    if glint.x >= 0.5 || glint.y >= 0.5 || glint.rotation.abs() >= 90. {
        return Err(Error::BrokenRule {
            key: "droplet.glint",
            rule: "the glint is a tilted ellipse in the top-left quarter",
        });
    }
    // Hover brightens the body and sheen, and hover and press grow the wash.
    ordered([
        ("droplet.gradient.top", gradient.top),
        ("droplet.hover_gradient.top", hover_gradient.top),
    ])?;
    ordered([
        ("droplet.gradient.bottom", gradient.bottom),
        ("droplet.hover_gradient.bottom", hover_gradient.bottom),
    ])?;
    ordered([
        ("droplet.sheen.opacity", sheen.opacity),
        ("droplet.sheen.hover", sheen.hover),
    ])?;
    ordered([("droplet.tone_wash", tone_wash), ("droplet.wash", wash)])?;
    for (key, scale) in [
        ("droplet.hover_wash_scale", hover_wash_scale),
        ("droplet.glint.hover_scale", glint.hover_scale),
        ("droplet.pressed.wash_scale", pressed.wash_scale),
    ] {
        if scale < 1. {
            return Err(Error::BrokenRule {
                key,
                rule: "hover and press strengthen the droplet, so this must be at least 1",
            });
        }
    }
    // A press squashes the droplet about its bottom centre, slides the glint
    // right and down, and shrinks the shadow.
    if pressed.width < 1. || pressed.height > 1. || pressed.glint_x < 0. || pressed.glint_y < 0. {
        return Err(Error::BrokenRule {
            key: "droplet.pressed",
            rule: "a press squashes the droplet wider and shorter and slides the glint right and down",
        });
    }
    if pressed.shadow.sigma > shadow.key.sigma || pressed.shadow.y > shadow.key.y {
        return Err(Error::BrokenRule {
            key: "droplet.pressed.shadow",
            rule: "a pressed droplet's shadow must shrink",
        });
    }
    // The layers nest inside the smallest droplet: the refraction ring
    // inside the rim light, and the sheen and caustic inside its halves.
    ordered([
        ("droplet.rim_light.width", rim_light.width),
        ("droplet.refraction.inset", refraction.inset),
    ])?;
    ordered([
        ("droplet.caustic.width", caustic.width),
        ("droplet.caustic.offset", caustic.offset),
    ])?;
    let half = sizes.small / 2.;
    for (key, length) in [
        ("droplet.sheen.inset", sheen.inset),
        ("droplet.caustic.offset", caustic.offset + caustic.width),
        ("droplet.label.spinner_stroke", label.spinner_stroke * 2.),
    ] {
        if length >= half {
            return Err(Error::BrokenRule {
                key,
                rule: "this layer must fit inside half the smallest droplet",
            });
        }
    }
    ordered([
        ("droplet.sizes.small", sizes.small),
        ("droplet.sizes.medium", sizes.medium),
        ("droplet.sizes.large", sizes.large),
        ("droplet.sizes.pill_min_width", sizes.pill_min_width),
    ])?;
    for (key, length) in [
        ("droplet.label.size", label.size),
        ("droplet.label.icon", label.icon),
        ("droplet.label.spinner", label.spinner),
    ] {
        ordered([(key, length), ("droplet.sizes.small", sizes.small)])?;
    }
    if label.icon + label.gap + label.size > sizes.pill_min_width {
        return Err(Error::BrokenRule {
            key: "droplet.label",
            rule: "the icon, gap, and label must fit in the least pill width",
        });
    }
    Ok(())
}

fn validate_scales(tokens: &Meniscus) -> Result<()> {
    let radii = &tokens.radii;
    ordered([
        ("radii.chip", radii.chip),
        ("radii.button", radii.button),
        ("radii.field", radii.field),
        ("radii.group", radii.group),
        ("radii.container", radii.container),
    ])?;
    ordered([
        ("radii.minimum", radii.minimum),
        ("radii.container", radii.container),
    ])?;
    if !tokens.spacing.scale.is_sorted() {
        return Err(Error::BrokenRule {
            key: "spacing.scale",
            rule: "the steps must grow",
        });
    }
    // A pill is at least as wide as it is tall, or its ends would overlap.
    ordered([
        ("osd.height", tokens.osd.height),
        ("osd.max_width", tokens.osd.max_width),
    ])?;
    // A tooltip is at least as wide as it is tall. No rule ties its height
    // to `radii.chip`: the tooltip draws its corners at half its height
    // where the chip radius is larger. §7
    ordered([
        ("tooltip.height", tokens.tooltip.height),
        ("tooltip.max_width", tokens.tooltip.max_width),
    ])?;
    // A tooltip rises toward its trigger's surface and stops short of it.
    ordered([
        ("motion.tooltip.rise", tokens.motion.tooltip.rise),
        ("tooltip.gap", tokens.tooltip.gap),
    ])?;
    // The nub is a low bump on a popover's edge, wider than it stands. §2.3
    ordered([
        ("frost.nub.height", tokens.frost.nub.height),
        ("frost.nub.width", tokens.frost.nub.width),
    ])?;
    // A see-through pane is thinner than any frost surface.
    ordered([
        (
            "frost.see_through_opacity",
            tokens.frost.see_through_opacity,
        ),
        ("frost.menu_opacity", tokens.frost.menu_opacity),
        ("frost.popover_opacity", tokens.frost.popover_opacity),
    ])
}

fn validate_controls(controls: &Controls) -> Result<()> {
    let Controls {
        target,
        selection,
        focus,
        input_focus,
        toggle,
        segmented,
    } = *controls;
    // Section 8: no target is under 28 px.
    if target < 28. {
        return Err(Error::BrokenRule {
            key: "controls.target",
            rule: "a target must be at least 28 px",
        });
    }
    // Colour is never the only signal, so a selection shows its hug and its
    // border, and keyboard focus shows a ring that stands off the control.
    for (key, shown) in [
        (
            "controls.selection.opacity",
            selection.opacity.percent() > 0,
        ),
        ("controls.selection.border", selection.border.percent() > 0),
        ("controls.focus.opacity", focus.opacity.percent() > 0),
        ("controls.focus.width", focus.width > 0.),
        ("controls.focus.gap", focus.gap > 0.),
        ("controls.input_focus.width", input_focus.width > 0.),
        (
            "controls.input_focus.opacity",
            input_focus.opacity.percent() > 0,
        ),
    ] {
        if !shown {
            return Err(Error::BrokenRule {
                key,
                rule: "the signal must show, so it must be above 0",
            });
        }
    }
    // A toggle is a pill track that fits in a target, wider than it is tall
    // so the knob has somewhere to go, and its knob fits inside it.
    ordered([
        ("controls.toggle.height", toggle.height),
        ("controls.target", target),
    ])?;
    ordered([
        ("controls.toggle.height", toggle.height),
        ("controls.toggle.width", toggle.width),
    ])?;
    if toggle.inset * 2. >= toggle.height {
        return Err(Error::BrokenRule {
            key: "controls.toggle.inset",
            rule: "the knob must fit in the track, so twice the inset must be under the height",
        });
    }
    // A segment keeps the least target height inside the group's padding.
    if segmented.padding * 2. >= target {
        return Err(Error::BrokenRule {
            key: "controls.segmented.padding",
            rule: "a segment must fit in the group, so twice the padding must be under the target",
        });
    }
    Ok(())
}

fn validate_motion(motion: &Motion) -> Result<()> {
    let durations = motion.durations;
    ordered([
        ("motion.micro", durations.micro),
        ("motion.small", durations.small),
        ("motion.medium", durations.medium),
        ("motion.large", durations.large),
        ("motion.hero", durations.hero),
    ])?;
    ordered([
        ("motion.overshoot_soft", motion.overshoot_soft),
        ("motion.overshoot", motion.overshoot),
    ])?;
    if motion.press_spring.omega == 0. {
        return Err(Error::BrokenRule {
            key: "motion.press_spring",
            rule: "a press must spring back past rest, so omega must be above 0",
        });
    }
    let popover = motion.popover;
    if popover.page_blob_opacity.percent() == 0 {
        return Err(Error::BrokenRule {
            key: "motion.popover.page_blob_opacity",
            rule: "a page must emerge from a blob that shows, so it must be above 0",
        });
    }
    if !(0. ..=1.).contains(&popover.page_fade_end) || popover.page_fade_end == 0. {
        return Err(Error::BrokenRule {
            key: "motion.popover.page_fade_end",
            rule: "a page's content must fade in during its emerge, so it must be above 0 and at most 1",
        });
    }
    Ok(())
}

/// Check that a scale grows: no token exceeds the one after it.
fn ordered<T: PartialOrd, const N: usize>(scale: [(&'static str, T); N]) -> Result<()> {
    for pair in scale.windows(2) {
        if let [(lesser, below), (greater, above)] = pair
            && below > above
        {
            return Err(Error::OutOfOrder { lesser, greater });
        }
    }
    Ok(())
}

// endregion: --- Validation

// region:    --- Support

/// WCAG's minimum contrast for user-interface marks such as focus rings.
const MIN_MARK_CONTRAST: f64 = 3.0;

/// The longest duration a token may hold.
const MAX_MILLIS: i64 = 10_000;

/// Apply `field` to every entry of the table at `key`.
fn each(
    key: &str,
    value: &Value,
    mut field: impl FnMut(&str, &str, &Value) -> Result<()>,
) -> Result<()> {
    let Value::Table(table) = value else {
        return Err(wrong_type(key, "a table"));
    };
    for (name, value) in table {
        let child = if key.is_empty() {
            name.clone()
        } else {
            format!("{key}.{name}")
        };
        field(name, &child, value)?;
    }
    Ok(())
}

fn color(key: &str, value: &Value) -> Result<Color> {
    let Value::String(text) = value else {
        return Err(wrong_type(
            key,
            "a colour string such as \"#FAFAF9\" or \"#0000001F\"",
        ));
    };
    text.parse().map_err(|error| invalid(key, error))
}

/// A colour that must be opaque: a fill, an ink, or a tint whose opacity has
/// its own key.
fn solid_color(key: &str, value: &Value) -> Result<Color> {
    let color = color(key, value)?;
    if color.alpha != 255 {
        return Err(invalid(key, "must be opaque #RRGGBB"));
    }
    Ok(color)
}

fn opacity(key: &str, value: &Value) -> Result<Opacity> {
    let Value::Integer(percent) = *value else {
        return Err(wrong_type(key, "a whole percentage from 0 to 100"));
    };
    u8::try_from(percent)
        .map_err(|_| invalid(key, format!("{percent} is not a percentage from 0 to 100")))
        .and_then(|percent| Opacity::try_from(percent).map_err(|error| invalid(key, error)))
}

fn switch(key: &str, value: &Value) -> Result<bool> {
    value
        .as_bool()
        .ok_or_else(|| wrong_type(key, "true or false"))
}

fn number(key: &str, value: &Value) -> Result<f32> {
    let number = match *value {
        Value::Integer(number) => number as f32,
        Value::Float(number) => number as f32,
        _ => return Err(wrong_type(key, "a number")),
    };
    if !number.is_finite() {
        return Err(invalid(key, "must be a finite number"));
    }
    Ok(number)
}

/// A length in px, at least 0.
fn length(key: &str, value: &Value) -> Result<f32> {
    let length = number(key, value)?;
    if length < 0. {
        return Err(invalid(key, format!("must be at least 0 px, got {length}")));
    }
    Ok(length)
}

/// A fraction of a length or of a motion's progress, from 0 to 1.
fn fraction(key: &str, value: &Value) -> Result<f32> {
    let fraction = number(key, value)?;
    if !(0. ..=1.).contains(&fraction) {
        return Err(invalid(key, format!("must be from 0 to 1, got {fraction}")));
    }
    Ok(fraction)
}

fn millis(key: &str, value: &Value) -> Result<Duration> {
    let Value::Integer(millis) = *value else {
        return Err(wrong_type(key, "whole milliseconds"));
    };
    if !(1..=MAX_MILLIS).contains(&millis) {
        return Err(invalid(
            key,
            format!("must be from 1 to {MAX_MILLIS} ms, got {millis}"),
        ));
    }
    Ok(Duration::from_millis(millis.unsigned_abs()))
}

fn array<'a>(key: &str, value: &'a Value) -> Result<&'a [Value]> {
    let Value::Array(values) = value else {
        return Err(wrong_type(key, "an array"));
    };
    Ok(values)
}

fn bezier(key: &str, value: &Value) -> Result<CubicBezier> {
    let values = array(key, value)?;
    let [x1, y1, x2, y2] = values else {
        return Err(wrong_type(key, "a cubic-bezier [x1, y1, x2, y2]"));
    };
    CubicBezier::new(
        number(key, x1)?,
        number(key, y1)?,
        number(key, x2)?,
        number(key, y2)?,
    )
    .map_err(|error| invalid(key, error))
}

fn overshoot(key: &str, value: &Value) -> Result<Overshoot> {
    Overshoot::new(number(key, value)?).map_err(|error| invalid(key, error))
}

fn wrong_type(key: &str, expected: &'static str) -> Error {
    Error::WrongType {
        key: key.to_owned(),
        expected,
    }
}

fn invalid(key: &str, reason: impl ToString) -> Error {
    Error::InvalidValue {
        key: key.to_owned(),
        reason: reason.to_string(),
    }
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::theme::Backdrop;
    use crate::theme::Tokens;

    #[test]
    fn test_theme_manifest_parse_contrast_measure_wallpaper_is_a_switch() -> Result<()> {
        // -- Exec
        let off = parse("[contrast]\nmeasure_wallpaper = false")?;
        let wrong = parse("[contrast]\nmeasure_wallpaper = 0");

        // -- Check
        assert!(Meniscus::default().contrast.measure_wallpaper);
        assert!(!off.contrast.measure_wallpaper);
        assert_eq!(off.contrast.darkest, Color::black());
        let Err(Error::WrongType { key, .. }) = wrong else {
            return Err("a number should not be a switch".into());
        };
        assert_eq!(key, "contrast.measure_wallpaper");

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_applies_a_partial_override() -> Result<()> {
        // -- Setup & Fixtures
        let text = r##"
            [colors]
            accent = "#2A7AE2"

            [glass]
            opacity = 60
            rim = { light = "#FFFFFFCC" }

            [frost.shadow.key]
            sigma = 20

            [frost.nub]
            width = 26

            [radii]
            minimum = 4

            [motion]
            medium = 240
            ease_out = [0.2, 1.0, 0.4, 1.0]
            popover = { open = 400, page_blob_opacity = 20, page_fade_end = 0.6 }
            press_spring = { damping = 6.0 }
        "##;

        // -- Exec
        let tokens = parse(text)?;

        // -- Check
        let built_in = Meniscus::default();
        assert_eq!(tokens.colors.accent, Color::from_rgb(0x2A, 0x7A, 0xE2));
        assert_eq!(tokens.glass.opacity.percent(), 60);
        assert_eq!(tokens.glass.rim.light, Color::new(255, 255, 255, 0xCC));
        assert_eq!(tokens.glass.rim.dark, built_in.glass.rim.dark);
        assert_eq!(tokens.frost.shadow.key.sigma, 20.);
        assert_eq!(tokens.frost.shadow.key.y, built_in.frost.shadow.key.y);
        assert_eq!(tokens.frost.nub.width, 26.);
        assert_eq!(tokens.frost.nub.height, built_in.frost.nub.height);
        assert_eq!(tokens.radii.minimum, 4.);
        assert_eq!(tokens.motion.durations.medium, Duration::from_millis(240));
        assert_eq!(tokens.motion.ease_out, CubicBezier::new(0.2, 1., 0.4, 1.)?);
        assert_eq!(tokens.motion.popover.open, Duration::from_millis(400));
        assert_eq!(tokens.motion.popover.close, built_in.motion.popover.close);
        assert_eq!(tokens.motion.popover.page_blob_opacity.percent(), 20);
        assert_eq!(tokens.motion.popover.page_fade_end, 0.6);
        assert_eq!(tokens.motion.press_spring.damping, 6.);
        assert_eq!(tokens.motion.press_spring.omega, 13.);
        // Everything the file leaves out keeps the built-in value.
        assert_eq!(tokens.colors.ink, built_in.colors.ink);
        assert_eq!(tokens.paper, built_in.paper);
        assert_eq!(tokens.spacing, built_in.spacing);

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_osd_overrides_the_pill_and_keeps_it_a_pill() -> Result<()> {
        // -- Exec
        let tokens = parse("[osd]\nheight = 32\ngap = 6")?;

        // -- Check
        assert_eq!(tokens.osd.height, 32.);
        assert_eq!(tokens.osd.gap, 6.);
        assert_eq!(tokens.osd.padding, Meniscus::default().osd.padding);
        // A pill narrower than it is tall is not a pill.
        let Err(Error::OutOfOrder { lesser, greater }) =
            parse("[osd]\nheight = 64\nmax_width = 48")
        else {
            return Err("a pill taller than it is wide should be rejected".into());
        };
        assert_eq!((lesser, greater), ("osd.height", "osd.max_width"));

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_tooltip_overrides_its_size_and_motion_and_keeps_its_rules()
    -> Result<()> {
        // -- Exec
        let tokens = parse(
            "[tooltip]\nheight = 28\ngap = 8\npadding = 10\nmax_width = 320\n\
             [motion.tooltip]\nfade = 120\nrise = 2\n\
             [dark_frost]\nopacity = 95\n",
        )?;

        // -- Check
        assert_eq!(
            (
                tokens.tooltip.height,
                tokens.tooltip.gap,
                tokens.tooltip.padding,
                tokens.tooltip.max_width
            ),
            (28., 8., 10., 320.)
        );
        assert_eq!(tokens.motion.tooltip.fade, Duration::from_millis(120));
        assert_eq!(tokens.motion.tooltip.rise, 2.);
        assert_eq!(tokens.dark_frost.opacity, Opacity::from_percent(95));
        // The delay keeps its own key.
        assert_eq!(tokens.motion.tooltip_delay, Duration::from_millis(450));
        // A tooltip is at least as wide as it is tall.
        assert!(matches!(
            parse("[tooltip]\nheight = 40\nmax_width = 32\n"),
            Err(Error::OutOfOrder {
                lesser: "tooltip.height",
                greater: "tooltip.max_width"
            })
        ));
        // Its height is free of `radii.chip`, whose corners it clamps.
        assert_eq!(parse("[tooltip]\nheight = 12\n")?.tooltip.height, 12.);
        // It rises no further than the gap to its trigger's surface.
        assert!(matches!(
            parse("[motion.tooltip]\nrise = 9\n"),
            Err(Error::OutOfOrder {
                lesser: "motion.tooltip.rise",
                greater: "tooltip.gap"
            })
        ));
        assert!(matches!(
            parse("[tooltip]\nwidth = 3\n"),
            Err(Error::UnknownKey(key)) if key == "tooltip.width"
        ));
        // Light text cannot read on a light tint at any opacity.
        assert!(matches!(
            parse("[dark_frost]\ntint = \"#C8CCD0\"\nopacity = 100\n"),
            Err(Error::LowContrast { .. } | Error::Unreadable { .. })
        ));

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_empty_file_gives_the_built_in_tokens() -> Result<()> {
        // -- Exec
        let tokens = parse("")?;

        // -- Check
        assert_eq!(tokens, Meniscus::default());

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_unknown_key_names_its_path() -> Result<()> {
        // -- Exec & Check
        for (text, key) in [
            ("[colors]\ndangr = \"#C01C28\"", "colors.dangr"),
            ("[colours]\ndanger = \"#C01C28\"", "colours"),
            ("[frost.shadow.key]\nblur = 3", "frost.shadow.key.blur"),
            ("[motion.popover]\nopen_ms = 300", "motion.popover.open_ms"),
        ] {
            let Err(Error::UnknownKey(path)) = parse(text) else {
                return Err(format!("{text} should be an unknown key").into());
            };
            assert_eq!(path, key);
        }

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_bad_value_names_its_key() -> Result<()> {
        // -- Exec & Check
        for (text, key) in [
            ("[colors]\nink = \"2E3436\"", "colors.ink"),
            ("[colors]\nink = \"#2E343680\"", "colors.ink"),
            ("[glass]\nopacity = 140", "glass.opacity"),
            ("[radii]\nchip = -2", "radii.chip"),
            ("[motion]\nmicro = 0", "motion.micro"),
            (
                "[motion]\nease_in_out = [1.5, 0.0, 0.35, 1.0]",
                "motion.ease_in_out",
            ),
            ("[motion.press_spring]\ndamping = 0", "motion.press_spring"),
            (
                "[motion.popover]\npage_blob_opacity = 140",
                "motion.popover.page_blob_opacity",
            ),
            (
                "[motion.popover]\npage_fade_end = 1.5",
                "motion.popover.page_fade_end",
            ),
            ("[spacing]\nscale = [4, 8]", "spacing.scale"),
        ] {
            let Err(Error::InvalidValue { key: path, .. }) = parse(text) else {
                return Err(format!("{text} should be an invalid value").into());
            };
            assert_eq!(path, key);
        }
        for (text, key) in [
            ("[colors]\nink = 3", "colors.ink"),
            ("[glass]\nopacity = 0.5", "glass.opacity"),
            ("[motion]\nmedium = \"260ms\"", "motion.medium"),
            ("colors = 1", "colors"),
        ] {
            let Err(Error::WrongType { key: path, .. }) = parse(text) else {
                return Err(format!("{text} should be the wrong type").into());
            };
            assert_eq!(path, key);
        }

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_rejects_tokens_that_break_the_design_rules() -> Result<()> {
        // -- Exec & Check
        let Err(Error::LowContrast { ink, surface, .. }) = parse("[colors]\ndanger = \"#F08080\"")
        else {
            return Err("a pale danger ink should fail contrast".into());
        };
        assert_eq!((ink, surface), ("colors.danger", "colors.paper"));

        let Err(Error::LowContrast { ink, surface, .. }) = parse("[glass]\ntint = \"#C8C8C8\"")
        else {
            return Err("a grey glass tint should fail its glass inks".into());
        };
        assert_eq!((ink, surface), ("colors.ink_glass_2", "glass.tint"));

        for (text, keys) in [
            ("[motion]\nsmall = 300", ("motion.small", "motion.medium")),
            (
                "[radii]\nminimum = 20",
                ("radii.minimum", "radii.container"),
            ),
            (
                "[frost.shadow.key]\ny = 4",
                ("paper.shadow.key.y", "frost.shadow.key.y"),
            ),
            (
                "[motion]\novershoot_soft = 2.0",
                ("motion.overshoot_soft", "motion.overshoot"),
            ),
            (
                "[frost]\nsee_through_opacity = 60",
                ("frost.see_through_opacity", "frost.menu_opacity"),
            ),
            (
                "[frost.nub]\nheight = 30",
                ("frost.nub.height", "frost.nub.width"),
            ),
        ] {
            let Err(Error::OutOfOrder { lesser, greater }) = parse(text) else {
                return Err(format!("{text} should be out of order").into());
            };
            assert_eq!((lesser, greater), keys);
        }
        for (text, key) in [
            ("[glass.rim]\nlight = \"#00000040\"", "glass.rim"),
            ("[colors]\nink_3 = \"#2E3436\"", "colors.ink_3"),
            ("[paper.shadow.contact]\nsigma = 30", "paper.shadow"),
            (
                "[motion.popover]\npage_blob_opacity = 0",
                "motion.popover.page_blob_opacity",
            ),
            (
                "[motion.popover]\npage_fade_end = 0",
                "motion.popover.page_fade_end",
            ),
        ] {
            let Err(Error::BrokenRule { key: path, .. }) = parse(text) else {
                return Err(format!("{text} should break a rule").into());
            };
            assert_eq!(path, key);
        }

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_overrides_droplet_layers_and_the_backdrop() -> Result<()> {
        // -- Setup & Fixtures
        let text = r##"
            [droplet]
            wash = 30
            sheen = { hover = 85 }
            glint = { x = 0.25 }
            pressed = { shadow = { sigma = 3 } }

            [contrast]
            darkest = "#202020"
        "##;

        // -- Exec
        let tokens = parse(text)?;

        // -- Check
        let built_in = Meniscus::default();
        assert_eq!(tokens.droplet.wash.percent(), 30);
        assert_eq!(tokens.droplet.sheen.hover.percent(), 85);
        assert_eq!(tokens.droplet.sheen.opacity, built_in.droplet.sheen.opacity);
        assert_eq!(tokens.droplet.glint.x, 0.25);
        assert_eq!(tokens.droplet.pressed.shadow.sigma, 3.);
        assert_eq!(
            tokens.droplet.pressed.shadow.y,
            built_in.droplet.pressed.shadow.y
        );
        assert_eq!(tokens.contrast.darkest, Color::from_rgb(0x20, 0x20, 0x20));
        assert_eq!(tokens.contrast.lightest, Color::white());

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_rejects_droplets_that_break_section_4() -> Result<()> {
        // -- Exec & Check
        for (text, keys) in [
            (
                "[droplet.sizes]\nsmall = 50",
                ("droplet.sizes.small", "droplet.sizes.medium"),
            ),
            (
                "[droplet.sheen]\nhover = 50",
                ("droplet.sheen.opacity", "droplet.sheen.hover"),
            ),
            (
                "[droplet]\ntone_wash = 40",
                ("droplet.tone_wash", "droplet.wash"),
            ),
        ] {
            let Err(Error::OutOfOrder { lesser, greater }) = parse(text) else {
                return Err(format!("{text} should be out of order").into());
            };
            assert_eq!((lesser, greater), keys);
        }
        for (text, key) in [
            ("[droplet.glint]\nx = 0.8", "droplet.glint"),
            ("[droplet.pressed]\nheight = 1.2", "droplet.pressed"),
            ("[droplet]\nunderlay = 100", "droplet.underlay"),
            (
                "[droplet.pressed.shadow]\nsigma = 9",
                "droplet.pressed.shadow",
            ),
        ] {
            let Err(Error::BrokenRule { key: path, .. }) = parse(text) else {
                return Err(format!("{text} should break a rule").into());
            };
            assert_eq!(path, key);
        }
        let Err(Error::InvalidValue { key, .. }) = parse("[droplet.glint]\nx = 1.5") else {
            return Err("a glint outside the droplet should be invalid".into());
        };
        assert_eq!(key, "droplet.glint.x");

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_overrides_the_control_tokens() -> Result<()> {
        // -- Setup & Fixtures
        let text = r##"
            [controls]
            target = 32
            selection = { opacity = 90, border = 50 }
            focus = { width = 3, gap = 2, opacity = 80 }
            toggle = { width = 40, height = 24, inset = 3, off = "#00000033" }
            segmented = { padding = 3 }
        "##;

        // -- Exec
        let controls = parse(text)?.controls;

        // -- Check
        assert_eq!(controls.target, 32.);
        assert_eq!(controls.selection.opacity.percent(), 90);
        assert_eq!(controls.selection.border.percent(), 50);
        assert_eq!(controls.selection.tint, Color::white());
        assert_eq!((controls.focus.width, controls.focus.gap), (3., 2.),);
        assert_eq!(controls.focus.opacity.percent(), 80);
        assert_eq!(
            (
                controls.toggle.width,
                controls.toggle.height,
                controls.toggle.inset
            ),
            (40., 24., 3.),
        );
        assert_eq!(controls.toggle.off, Color::new(0, 0, 0, 0x33));
        assert_eq!(controls.segmented.padding, 3.);

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_overrides_the_focus_of_droplets_and_inputs() -> Result<()> {
        // -- Setup & Fixtures
        let text = r##"
            [droplet.focus]
            ring = { width = 3, gap = 4, opacity = 70 }
            halo = { width = 1, gap = 8, opacity = 20 }

            [controls]
            input_focus = { width = 4, opacity = 40 }
        "##;

        // -- Exec
        let tokens = parse(text)?;

        // -- Check
        let focus = tokens.droplet.focus;
        assert_eq!((focus.ring.width, focus.ring.gap), (3., 4.));
        assert_eq!(focus.ring.opacity.percent(), 70);
        assert_eq!((focus.halo.width, focus.halo.gap), (1., 8.));
        assert_eq!(focus.halo.opacity.percent(), 20);
        let input = tokens.controls.input_focus;
        assert_eq!(input.width, 4.);
        assert_eq!(input.opacity.percent(), 40);

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_rejects_focus_that_breaks_sections_4_and_8() -> Result<()> {
        // -- Exec & Check
        for (text, key) in [
            // The softer ring would sit on the ring inside it.
            ("[droplet.focus.halo]\ngap = 5", "droplet.focus.halo.gap"),
            (
                "[droplet.focus.ring]\nopacity = 0",
                "droplet.focus.ring.opacity",
            ),
            ("[droplet.focus.ring]\ngap = 0", "droplet.focus.ring.gap"),
            (
                "[droplet.focus.halo]\nwidth = 0",
                "droplet.focus.halo.width",
            ),
            (
                "[controls.input_focus]\nwidth = 0",
                "controls.input_focus.width",
            ),
            (
                "[controls.input_focus]\nopacity = 0",
                "controls.input_focus.opacity",
            ),
        ] {
            let Err(Error::BrokenRule { key: path, .. }) = parse(text) else {
                return Err(format!("{text} should break a rule").into());
            };
            assert_eq!(path, key);
        }
        // The outer ring is the softer one.
        let Err(Error::OutOfOrder { lesser, greater }) =
            parse("[droplet.focus.halo]\nopacity = 80")
        else {
            return Err("a halo stronger than its ring should be out of order".into());
        };
        assert_eq!(
            (lesser, greater),
            ("droplet.focus.halo.opacity", "droplet.focus.ring.opacity")
        );

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_rejects_controls_that_break_sections_3_and_8() -> Result<()> {
        // -- Exec & Check
        for (text, key) in [
            ("[controls]\ntarget = 24", "controls.target"),
            ("[controls.focus]\ngap = 0", "controls.focus.gap"),
            ("[controls.focus]\nopacity = 0", "controls.focus.opacity"),
            (
                "[controls.selection]\nborder = 0",
                "controls.selection.border",
            ),
            ("[controls.toggle]\ninset = 10", "controls.toggle.inset"),
            (
                "[controls.segmented]\npadding = 14",
                "controls.segmented.padding",
            ),
        ] {
            let Err(Error::BrokenRule { key: path, .. }) = parse(text) else {
                return Err(format!("{text} should break a rule").into());
            };
            assert_eq!(path, key);
        }
        for (text, keys) in [
            (
                "[controls.toggle]\nheight = 30",
                ("controls.toggle.height", "controls.target"),
            ),
            (
                "[controls.toggle]\nwidth = 10",
                ("controls.toggle.height", "controls.toggle.width"),
            ),
        ] {
            let Err(Error::OutOfOrder { lesser, greater }) = parse(text) else {
                return Err(format!("{text} should be out of order").into());
            };
            assert_eq!((lesser, greater), keys);
        }
        // The accent ink cannot read on a hug of its own colour.
        let Err(Error::Unreadable { tint, .. }) = parse("[controls.selection]\ntint = \"#1A5FB4\"")
        else {
            return Err("a selection tint in the accent ink should be unreadable".into());
        };
        assert_eq!(tint, "controls.selection.tint");

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_control_ink_unreadable_when_pressed_falls_back_to_the_darkest_ink()
    -> Result<()> {
        // -- Setup & Fixtures
        let white = Backdrop::solid(Color::white());

        // -- Exec
        // #656769 reads on the resting utility tint, but not once a press
        // darkens it. The tokens stand, and control text takes `colors.ink`.
        let meniscus = parse("[colors]\nink_glass = \"#656769\"")?;
        let tokens = Tokens::new(meniscus, Preferences::default()).over(white);
        let designed = Tokens::default().over(white);

        // -- Check
        assert_eq!(tokens.utility.text, meniscus.colors.ink);
        assert_eq!(designed.utility.text, designed.colors.ink_glass);

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_rejects_a_backdrop_range_that_is_upside_down() -> Result<()> {
        // -- Exec
        let result = parse("[contrast]\ndarkest = \"#FFFFFF\"\nlightest = \"#000000\"");

        // -- Check
        let Err(Error::BrokenRule { key, .. }) = result else {
            return Err("an upside-down backdrop should break a rule".into());
        };
        assert_eq!(key, "contrast.darkest");

        Ok(())
    }

    #[test]
    fn test_theme_manifest_parse_reports_syntax_errors() -> Result<()> {
        // -- Exec & Check
        assert!(matches!(parse("[colors\nink = 1"), Err(Error::Syntax(_))));

        Ok(())
    }

    #[test]
    fn test_theme_manifest_validate_accepts_the_built_in_tokens() -> Result<()> {
        // -- Exec & Check
        validate(&Meniscus::default())?;

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_theme_manifest_load_from_path_missing_file_gives_the_built_in_tokens() -> Result<()> {
        // -- Setup & Fixtures
        let path = temp_path("missing");
        let _ = fs::remove_file(&path);

        // -- Exec
        let tokens = load_from_path(&path)?;

        // -- Check
        assert_eq!(tokens, Meniscus::default());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_theme_manifest_load_from_path_reads_overrides_from_the_file() -> Result<()> {
        // -- Setup & Fixtures
        let path = temp_path("file");
        fs::write(&path, "[radii]\ncontainer = 16\n")?;

        // -- Exec
        let tokens = load_from_path(&path);
        let _ = fs::remove_file(&path);

        // -- Check
        assert_eq!(tokens?.radii.container, 16.);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_theme_manifest_load_from_path_every_radius_at_16_loads_as_it_did_at_0_10_1()
    -> Result<()> {
        // -- Setup & Fixtures
        // The file obeys every rule 0.10.1 had, so no rule on a key that is
        // new since then may reject it.
        let path = temp_path("radii-16");
        fs::write(
            &path,
            "[radii]\nchip = 16\nbutton = 16\nfield = 16\ngroup = 16\ncontainer = 16\n\
             minimum = 16\n\n[colors]\naccent = \"#2A7AE2\"\n",
        )?;

        // -- Exec
        let tokens = load_from_path(&path);
        let _ = fs::remove_file(&path);

        // -- Check
        let tokens = tokens?;
        let radii = tokens.radii;
        assert_eq!(
            [
                radii.chip,
                radii.button,
                radii.field,
                radii.group,
                radii.container,
                radii.minimum
            ],
            [16.; 6]
        );
        assert_eq!(tokens.colors.accent, Color::from_rgb(0x2A, 0x7A, 0xE2));

        Ok(())
    }

    // -- Test Support

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rshell-tokens-{}-{name}.toml", std::process::id()))
    }
}

// endregion: --- Tests
