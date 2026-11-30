//! Which backdrop each shell surface is checked against.
//!
//! The contrast rule raises a translucent tint until its text reads over the
//! worst colour behind it. Where rshell cannot know that colour it assumes
//! black to white, and glass ends nearly solid. rshell draws the wallpaper
//! itself, though, so where it can prove that only the wallpaper is behind a
//! surface it checks against the wallpaper's own colours there.
//!
//! [`Backdrops`] holds what the compositor last reported and what was
//! measured, and [`Backdrops::backdrop`] is the one place every surface's
//! backdrop comes from.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use log::debug;

use crate::services::hyprland::{Blur, OutputSurfaces, SurfaceLayout};
use crate::services::output_router::Area;
use crate::services::wallpaper::{ImageRegion, WallpaperFit};
use crate::services::wallpaper_runtime::DecodedWallpaper;
use crate::theme::{Backdrop, Color, Tokens};

/// The layer-shell namespace of the wallpaper surfaces.
pub(in crate::ui) const WALLPAPER_NAMESPACE: &str = "rshell.wallpaper";

/// rshell's layer surfaces that draw nothing: the wallpaper itself, the
/// click target and the blur region behind a popup, and the dock's hot edge.
/// None of them changes what is behind another surface.
const UNDRAWN: [&str; 4] = [
    WALLPAPER_NAMESPACE,
    "rshell-popup-backdrop",
    "rshell-popup-blur",
    "rshell-dock-edge",
];

/// The backdrop of every shell surface the compositor has mapped.
#[derive(Default)]
pub(in crate::ui) struct Backdrops {
    /// Where the compositor last said the windows and layer surfaces are.
    layout: Option<SurfaceLayout>,
    wallpaper: Measurements,

    /// The backdrop each mapped surface is moving to, by namespace and
    /// output name.
    fades: HashMap<(String, String), Fade>,

    /// How far the card of a surface sits inside it, by namespace, as top,
    /// right, bottom, and left px: the room a frost surface keeps for its
    /// shadow. A surface without an entry is all card.
    card_insets: HashMap<String, [i32; 4]>,

    /// Whether the wallpaper behind the card of some mapped surface asks for
    /// other tints than the assumed backdrop does.
    wallpaper_matters: bool,
}

/// The wallpaper's colours, measured region by region.
#[derive(Default)]
struct Measurements {
    shown: Option<(DecodedWallpaper, WallpaperFit)>,

    /// Counts the wallpapers shown, so that a region measured in an earlier
    /// one is dropped.
    generation: u64,

    /// The regions asked for, and the colours of those that are measured.
    regions: HashMap<ImageRegion, Option<Measured>>,

    /// The regions asked for since the shell last took them to measure.
    queued: Vec<Measuring>,
}

/// One measured region: its colours, or that it is not all wallpaper.
type Measured = Option<Backdrop>;

/// A region to measure: the wallpaper's generation, the wallpaper, and the
/// region of it.
pub(in crate::ui) type Measuring = (u64, DecodedWallpaper, ImageRegion);

/// A measured region of the wallpaper of that generation.
pub(in crate::ui) type MeasuredRegion = (u64, ImageRegion, Measured);

/// A surface's backdrop on its way from one range to another.
#[derive(Clone, Copy)]
struct Fade {
    from: Backdrop,
    to: Backdrop,
    started: Instant,
}

// region:    --- Backdrops

impl Backdrops {
    /// The regions that need measuring. The shell measures each off the
    /// GPUI thread and hands the result to [`Backdrops::set_measured`].
    pub(in crate::ui) fn take_queued(&mut self) -> Vec<Measuring> {
        std::mem::take(&mut self.wallpaper.queued)
    }

    /// Take the compositor's new layout. Returns whether a surface's
    /// backdrop changed.
    pub(in crate::ui) fn set_layout(
        &mut self,
        layout: Option<SurfaceLayout>,
        tokens: &Tokens,
    ) -> bool {
        self.layout = layout;
        self.refresh(tokens)
    }

    /// Take the wallpaper now shown and its fit. Returns whether a surface's
    /// backdrop changed.
    pub(in crate::ui) fn set_wallpaper(
        &mut self,
        wallpaper: Option<&DecodedWallpaper>,
        fit: WallpaperFit,
        tokens: &Tokens,
    ) -> bool {
        let same = match (&self.wallpaper.shown, wallpaper) {
            (Some((shown, _)), Some(wallpaper)) => {
                std::sync::Arc::ptr_eq(&shown.render_image, &wallpaper.render_image)
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.wallpaper.generation += 1;
            self.wallpaper.regions.clear();
            self.wallpaper.queued.clear();
        }
        self.wallpaper.shown = wallpaper.map(|wallpaper| (wallpaper.clone(), fit));
        self.refresh(tokens)
    }

    /// Take how far the card of the surfaces `namespace` sits inside them.
    /// Their text is on the card, so their backdrop is what lies behind the
    /// card. It applies from the compositor's next layout, which is the
    /// first to hold a surface that is about to open.
    pub(in crate::ui) fn set_card_inset(&mut self, namespace: &str, inset: [i32; 4]) {
        self.card_insets.insert(namespace.to_owned(), inset);
    }

    /// Take one measured region. Returns whether a surface's backdrop changed.
    pub(in crate::ui) fn set_measured(&mut self, result: MeasuredRegion, tokens: &Tokens) -> bool {
        let (generation, region, backdrop) = result;
        if generation != self.wallpaper.generation {
            return false;
        }
        self.wallpaper.regions.insert(region, Some(backdrop));
        self.refresh(tokens)
    }

    /// The backdrop to check the surface `namespace` against now, and
    /// whether it is still moving. `output` names the surface's output, or
    /// is `None` for a surface that does not know it; then every output's
    /// surface of that namespace counts.
    ///
    /// `None` when the compositor has not mapped the surface, or has not
    /// said so yet. Its backdrop is then the assumed one.
    pub(in crate::ui) fn backdrop(
        &self,
        namespace: &str,
        output: Option<&str>,
        tokens: &Tokens,
    ) -> Option<(Backdrop, bool)> {
        let now = Instant::now();
        self.fades
            .iter()
            .filter(|((name, on), _)| name == namespace && output.is_none_or(|output| on == output))
            .map(|(_, fade)| fade.shown(now, tokens))
            .reduce(|(range, moving), (other, also)| (range.union(other), moving || also))
    }

    /// Whether a window that moves or changes size could change a surface's
    /// tint.
    ///
    /// The compositor sends no event for that, so the shell polls the layout
    /// while this holds. It holds while the wallpaper behind the card of
    /// some mapped surface, with nothing else there, asks for other tints
    /// than the assumed backdrop: a window that arrives would raise them,
    /// and one that leaves would lower them. It never holds while measuring is off, and
    /// every surface is drawn for the assumed backdrop while it does not.
    pub(in crate::ui) fn window_can_change_tint(&self) -> bool {
        self.wallpaper_matters
    }

    /// Work out every mapped surface's backdrop again and start a fade for
    /// each one that changed. Returns whether any did.
    fn refresh(&mut self, tokens: &Tokens) -> bool {
        let assumed = tokens.meniscus().contrast.backdrop();
        let measure = tokens.meniscus().contrast.measure_wallpaper;
        let assumed_tints = tints(&tokens.over(assumed));
        self.wallpaper_matters = false;
        let mut targets = Vec::new();
        for output in self.layout.iter().flat_map(|layout| &layout.outputs) {
            let mut namespaces: Vec<&str> = output
                .layers
                .iter()
                .map(|(namespace, _)| namespace.as_str())
                .filter(|namespace| {
                    namespace.starts_with("rshell-") && !UNDRAWN.contains(namespace)
                })
                .collect();
            namespaces.sort_unstable();
            namespaces.dedup();
            for namespace in namespaces {
                let blur = self
                    .layout
                    .as_ref()
                    .map_or(Blur::Unknown, |layout| layout.blur);
                let inset = self.card_insets.get(namespace).copied().unwrap_or_default();
                let wallpaper = measure
                    .then(|| wallpaper_behind(output, namespace, inset, blur, &mut self.wallpaper))
                    .flatten();
                self.wallpaper_matters |=
                    wallpaper.is_some_and(|(range, _)| tints(&tokens.over(range)) != assumed_tints);
                let proven = wallpaper.and_then(|(range, alone)| alone.then_some(range));
                targets.push((
                    (namespace.to_owned(), output.name.clone()),
                    proven.unwrap_or(assumed),
                ));
            }
        }

        let now = Instant::now();
        let mut changed = false;
        self.fades.retain(|key, _| {
            let mapped = targets.iter().any(|(target, _)| target == key);
            changed |= !mapped;
            mapped
        });
        for (key, to) in targets {
            // A surface is drawn over the assumed backdrop until the
            // compositor reports it, so that is where its first fade starts.
            let from = match self.fades.get(&key) {
                Some(fade) if fade.to == to => continue,
                Some(fade) => fade.shown(now, tokens).0,
                None => assumed,
            };
            if from != to {
                changed = true;
            }
            let (namespace, output) = &key;
            let opacity = tokens.over(to).opacity;
            debug!(
                "{namespace} on {output}: checked against {} to {} ({}), glass {}, frost {}",
                to.darkest,
                to.lightest,
                if to == assumed {
                    "assumed"
                } else {
                    "wallpaper"
                },
                opacity.glass,
                opacity.frost,
            );
            self.fades.insert(
                key,
                Fade {
                    from,
                    to,
                    started: now,
                },
            );
        }
        changed
    }
}

/// The wallpaper's colours behind the cards of the surfaces of `namespace`
/// on `output`, and whether rshell can prove that nothing else is behind
/// them. A card is its surface without `inset` px at its top, right, bottom,
/// and left.
///
/// `None` unless rshell's wallpaper surface covers the output, the blur is
/// one whose colours rshell can bound, and the wallpaper there is measured.
///
/// Nothing else is behind the cards while no window on a visible workspace
/// and no drawn layer surface below them touches them, or the strip around
/// them that the compositor's blur mixes in. Another program's wallpaper is
/// such a layer surface. With xray the blur mixes in only the wallpaper, so
/// only what lies under the card itself counts.
fn wallpaper_behind(
    output: &OutputSurfaces,
    namespace: &str,
    inset: [i32; 4],
    blur: Blur,
    wallpaper: &mut Measurements,
) -> Option<(Backdrop, bool)> {
    let (reach, xray, tone) = match blur {
        Blur::Off => (0, false, None),
        Blur::Kawase { reach, xray, tone } => (reach, xray, Some(tone)),
        Blur::Unknown => return None,
    };
    // A fractional scale can leave the reported surface one px short.
    let [width, height] = output.size;
    let covered = output.layers.iter().any(|(name, at)| {
        name == WALLPAPER_NAMESPACE
            && at.x <= 0
            && at.y <= 0
            && at.x + at.width >= width - 1
            && at.y + at.height >= height - 1
    });
    if !covered {
        return None;
    }
    let mut range: Option<Backdrop> = None;
    let mut alone = true;
    let [top, right, bottom, left] = inset;
    for (depth, (_, surface)) in output.layers.iter().enumerate() {
        if output.layers[depth].0 != namespace {
            continue;
        }
        let area = Area::new(
            surface.x + left,
            surface.y + top,
            surface.width - left - right,
            surface.height - top - bottom,
        );
        let mixed = area.grown(reach);
        let behind = if xray { area } else { mixed };
        let window = output
            .windows
            .iter()
            .any(|window| window.intersects(&behind));
        let layer = output.layers[..depth].iter().any(|(name, below)| {
            name != namespace && !UNDRAWN.contains(&name.as_str()) && below.intersects(&behind)
        });
        alone &= !window && !layer;
        let measured = wallpaper.backdrop(output.size, mixed)?;
        range = Some(range.map_or(measured, |range| range.union(measured)));
    }
    let range = match tone {
        Some(tone) => range?.through(tone)?,
        None => range?,
    };
    Some((range, alone))
}

/// The tints the translucent materials are drawn with.
fn tints(tokens: &Tokens) -> [Color; 4] {
    [
        tokens.ambient.background,
        tokens.utility.background,
        tokens.frost.background,
        tokens.see_through,
    ]
}

// endregion: --- Backdrops

// region:    --- Measurements

impl Measurements {
    /// The wallpaper's colours in `area` of an output of `size` px. `None`
    /// when the wallpaper does not cover the area, or while the area is
    /// being measured; the first request for an area queues it.
    fn backdrop(&mut self, size: [i32; 2], area: Area) -> Option<Backdrop> {
        let (wallpaper, fit) = self.shown.as_ref()?;
        let region = fit.image_region(size, [wallpaper.width, wallpaper.height], area)?;
        if let Some(measured) = self.regions.get(&region) {
            return (*measured)?;
        }
        self.queued
            .push((self.generation, wallpaper.clone(), region));
        self.regions.insert(region, None);
        None
    }
}

// endregion: --- Measurements

// region:    --- Fade

impl Fade {
    /// The backdrop shown at `now`, and whether the fade is still running.
    ///
    /// The fade takes the medium duration on the in-out curve. Under reduced
    /// motion it is the 120 ms crossfade that replaces every motion.
    fn shown(&self, now: Instant, tokens: &Tokens) -> (Backdrop, bool) {
        let motion = tokens.motion;
        let reduced = tokens.preferences().reduced_motion;
        let duration = if reduced {
            motion.reduced
        } else {
            motion.durations.medium
        };
        let elapsed = now.saturating_duration_since(self.started);
        if self.from == self.to || duration == Duration::ZERO || elapsed >= duration {
            return (self.to, false);
        }
        let progress = elapsed.as_secs_f32() / duration.as_secs_f32();
        let eased = if reduced {
            progress
        } else {
            motion.ease_in_out.ease(progress)
        };
        (self.from.mix(self.to, eased), true)
    }
}

// endregion: --- Fade

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::theme::{Color, Meniscus, Preferences};

    #[test]
    fn test_ui_shell_backdrop_fade_shown_moves_between_the_backdrops_for_the_medium_duration()
    -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let now = Instant::now();
        let fade = |ago: u64| Fade {
            from: Backdrop::solid(Color::white()),
            to: Backdrop::default(),
            started: now - Duration::from_millis(ago),
        };

        // -- Exec
        let (start, starting) = fade(0).shown(now, &tokens);
        let (middle, moving) = fade(130).shown(now, &tokens);
        let (end, ending) = fade(260).shown(now, &tokens);

        // -- Check
        assert_eq!((start, starting), (Backdrop::solid(Color::white()), true));
        // Half of 260 ms on the in-out curve is half the way.
        assert!(moving);
        assert_eq!(middle.lightest, Color::white());
        assert!(
            (126..=129).contains(&middle.darkest.red),
            "{}",
            middle.darkest
        );
        assert_eq!((end, ending), (Backdrop::default(), false));

        Ok(())
    }

    #[test]
    fn test_ui_shell_backdrop_fade_shown_reduced_motion_is_the_short_crossfade() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::new(
            Meniscus::default(),
            Preferences {
                reduced_motion: true,
                ..Preferences::default()
            },
        );
        let now = Instant::now();
        let fade = |ago: u64| Fade {
            from: Backdrop::solid(Color::white()),
            to: Backdrop::default(),
            started: now - Duration::from_millis(ago),
        };

        // -- Exec
        let (quarter, moving) = fade(30).shown(now, &tokens);
        let (end, ending) = fade(120).shown(now, &tokens);

        // -- Check
        // 30 of 120 ms, with no curve: a quarter of the way to black.
        assert!(moving);
        assert_eq!(quarter.darkest, Color::from_rgb(191, 191, 191));
        assert_eq!((end, ending), (Backdrop::default(), false));

        Ok(())
    }
}

// endregion: --- Tests
