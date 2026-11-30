//! Frost's depth: the room a shadow needs, the outline of a card with its
//! nub, and the pixels of the shadow. §2.3, §5.3
//!
//! A layer surface has no shadow of its own, so a frost surface is larger
//! than its card by a [`Margin`] and draws the shadow there. The card is
//! translucent, so the shadow is cut out under it: only the wallpaper and the
//! compositor's blur show through the tint, never the card's own shadow.

use crate::theme::meniscus::{Nub, Shadow, ShadowLayer};

/// How many σ of a shadow layer are drawn. Past 2 σ a layer has less than
/// 2.3% of its opacity left, under half a percent of black for the frost
/// shadow, so the cut does not show.
const REACH: f32 = 2.;

/// The straight steps each curve of an outline is flattened into.
const CURVE_STEPS: usize = 12;

/// The control points of a quarter circle drawn as a cubic curve.
const QUARTER_CIRCLE: f32 = 0.552_284_8;

/// Where a nub's flank leaves the edge and where it reaches the tip, as
/// shares of the nub's width: the soft shoulders of the design review's
/// system menu mockup (`m2-after.svg`, 6 px and 3.2 px of 22).
const NUB_SHOULDER: f32 = 6. / 22.;
const NUB_TIP: f32 = 3.2 / 22.;

/// The space around a card on its surface, in px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Margin {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

/// A frost card on its surface, in px from the surface's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Card {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub radius: f32,

    /// The nub that points at the control the card opened from.
    pub pointer: Option<Pointer>,
}

/// A card's nub and the control it points at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
    /// The control's centre, in px from the card's left edge.
    pub at: f32,
    pub width: f32,
    pub height: f32,

    /// Whether the control is below the card, so the nub points down.
    pub below: bool,
}

/// A closed outline as `[x, y]` points, clockwise on screen.
pub type Outline = Vec<[f32; 2]>;

// region:    --- Margin

impl Margin {
    /// The room `shadow` needs around the card that casts it: [`REACH`] σ of
    /// each layer, moved down by the layer's offset.
    pub fn from_shadow(shadow: &Shadow) -> Self {
        let layers = [shadow.key, shadow.contact];
        let reach =
            |side: fn(&ShadowLayer) -> f32| layers.iter().map(side).fold(0_f32, f32::max).ceil();
        let sides = reach(|layer| REACH * layer.sigma);
        Self {
            top: reach(|layer| REACH * layer.sigma - layer.y),
            right: sides,
            bottom: reach(|layer| REACH * layer.sigma + layer.y),
            left: sides,
        }
    }
}

// endregion: --- Margin

// region:    --- Card

impl Pointer {
    /// A nub of the token's size that points at `at`.
    pub fn new(at: f32, nub: Nub, below: bool) -> Self {
        Self {
            at,
            width: nub.width,
            height: nub.height,
            below,
        }
    }
}

impl Card {
    /// The x of the nub's tip on the surface. The nub stays on the straight
    /// part of the card's edge, so it can stop short of a control near a
    /// corner. `None` when the card has no nub or no room for one.
    pub fn nub_tip(&self) -> Option<f32> {
        let pointer = self.pointer?;
        let inset = self.corner() + pointer.width / 2.;
        (pointer.width > 0. && pointer.height > 0. && self.width >= 2. * inset)
            .then(|| self.left + pointer.at.clamp(inset, self.width - inset))
    }

    /// The card's outline: a rounded rectangle, with the nub standing out of
    /// the edge that faces the control.
    pub fn outline(&self) -> Outline {
        let Self {
            left, top, height, ..
        } = *self;
        let right = left + self.width;
        let bottom = top + height;
        let radius = self.corner();
        let bend = QUARTER_CIRCLE * radius;
        let below = self.pointer.is_some_and(|pointer| pointer.below);
        // A nub that points down is drawn on the top edge of the card
        // mirrored about its middle, then mirrored back.
        let mut path = Polyline::new([left + radius, top]);
        if let (Some(tip), Some(pointer)) = (self.nub_tip(), self.pointer) {
            let half = pointer.width / 2.;
            let peak = top - pointer.height;
            let shoulder = NUB_SHOULDER * pointer.width;
            let crest = NUB_TIP * pointer.width;
            path.line_to([tip - half, top]);
            path.cubic_to(
                [tip - half + shoulder, top],
                [tip - crest, peak],
                [tip, peak],
            );
            path.cubic_to(
                [tip + crest, peak],
                [tip + half - shoulder, top],
                [tip + half, top],
            );
        }
        path.line_to([right - radius, top]);
        path.cubic_to(
            [right - radius + bend, top],
            [right, top + radius - bend],
            [right, top + radius],
        );
        path.line_to([right, bottom - radius]);
        path.cubic_to(
            [right, bottom - radius + bend],
            [right - radius + bend, bottom],
            [right - radius, bottom],
        );
        path.line_to([left + radius, bottom]);
        path.cubic_to(
            [left + radius - bend, bottom],
            [left, bottom - radius + bend],
            [left, bottom - radius],
        );
        path.line_to([left, top + radius]);
        path.cubic_to(
            [left, top + radius - bend],
            [left + radius - bend, top],
            [left + radius, top],
        );
        let mut outline = path.points;
        // The last point closes the outline on its first.
        outline.pop();
        if below {
            for point in &mut outline {
                point[1] = top + bottom - point[1];
            }
            outline.reverse();
        }
        outline
    }

    fn corner(&self) -> f32 {
        self.radius
            .min(self.width / 2.)
            .min(self.height / 2.)
            .max(0.)
    }
}

/// `outline` moved `by` px toward its inside, or away from it when `by` is
/// negative. Each point moves along the normal of its two neighbours, which
/// holds for the smooth, finely stepped outlines of [`Card::outline`].
pub fn inset(outline: &[[f32; 2]], by: f32) -> Outline {
    let count = outline.len();
    (0..count)
        .map(|index| {
            let [x, y] = outline[index];
            let before = outline[(index + count - 1) % count];
            let after = outline[(index + 1) % count];
            let (along_x, along_y) = (after[0] - before[0], after[1] - before[1]);
            let length = along_x.hypot(along_y);
            if length == 0. {
                return [x, y];
            }
            // Clockwise on screen, the inside lies to the right of travel.
            [x - along_y / length * by, y + along_x / length * by]
        })
        .collect()
}

// endregion: --- Card

// region:    --- Shadow

/// The shadow that the shape `outline` casts on a surface of `size` device
/// px, as rows of straight RGBA. `scale` is the device px per px of the
/// outline and of the shadow's tokens.
///
/// Each layer is the shape moved down by the layer's offset and blurred by
/// its σ, in the layer's colour. The contact layer lies over the key layer,
/// and the shape itself is cut out of both.
pub fn shadow_pixels(outline: &[[f32; 2]], size: [u32; 2], scale: f32, shadow: &Shadow) -> Vec<u8> {
    let [width, height] = size.map(|side| side as usize);
    let layer = |layer: ShadowLayer| {
        let mut cover = coverage(outline, [width, height], scale, layer.y * scale);
        blur(&mut cover, [width, height], layer.sigma * scale);
        (cover, layer.color)
    };
    let (key, key_color) = layer(shadow.key);
    let (contact, contact_color) = layer(shadow.contact);
    let shape = coverage(outline, [width, height], scale, 0.);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for index in 0..width * height {
        let outside = 1. - shape[index];
        let under = key[index] * f32::from(key_color.alpha) / 255.;
        let over = contact[index] * f32::from(contact_color.alpha) / 255.;
        let alpha = over + under * (1. - over);
        let mix = |over_channel: u8, under_channel: u8| {
            if alpha == 0. {
                return 0;
            }
            let channel = (f32::from(over_channel) * over
                + f32::from(under_channel) * under * (1. - over))
                / alpha;
            channel.round() as u8
        };
        pixels.extend([
            mix(contact_color.red, key_color.red),
            mix(contact_color.green, key_color.green),
            mix(contact_color.blue, key_color.blue),
            (alpha * outside * 255.).round() as u8,
        ]);
    }
    pixels
}

/// How much of each device px of a `size` surface the shape `outline` covers
/// once it is scaled by `scale` and moved down by `down` device px: 0 to 1,
/// row by row.
fn coverage(outline: &[[f32; 2]], size: [usize; 2], scale: f32, down: f32) -> Vec<f32> {
    /// The scanlines that sample each row.
    const SAMPLES: usize = 4;
    let [width, height] = size;
    let mut cover = vec![0.; width * height];
    let points: Vec<[f32; 2]> = outline
        .iter()
        .map(|&[x, y]| [x * scale, y * scale + down])
        .collect();
    let edges = || points.iter().zip(points.iter().cycle().skip(1));
    let mut crossings = Vec::new();
    for row in 0..height {
        let cells = &mut cover[row * width..(row + 1) * width];
        for sample in 0..SAMPLES {
            let y = row as f32 + (sample as f32 + 0.5) / SAMPLES as f32;
            crossings.clear();
            for (from, to) in edges() {
                if (from[1] <= y && y < to[1]) || (to[1] <= y && y < from[1]) {
                    let along = (y - from[1]) / (to[1] - from[1]);
                    crossings.push(from[0] + (to[0] - from[0]) * along);
                }
            }
            crossings.sort_unstable_by(f32::total_cmp);
            for span in crossings.as_chunks::<2>().0 {
                let start = span[0].clamp(0., width as f32);
                let end = span[1].clamp(0., width as f32);
                let (first, last) = (start.floor() as usize, end.ceil() as usize);
                for (column, cell) in cells.iter_mut().enumerate().take(last).skip(first) {
                    let covered = end.min(column as f32 + 1.) - start.max(column as f32);
                    *cell += covered.max(0.) / SAMPLES as f32;
                }
            }
        }
    }
    cover
}

/// Blur `cells` by a Gaussian of `sigma` device px, as three box blurs each
/// way: the approximation SVG renderers use for `feGaussianBlur`, which is
/// what drew the specimen sheets. Nothing lies beyond the surface.
fn blur(cells: &mut [f32], size: [usize; 2], sigma: f32) {
    let [width, height] = size;
    if sigma <= 0. || width == 0 || height == 0 {
        return;
    }
    let mut line = Vec::new();
    for radius in box_radii(sigma) {
        for row in cells.chunks_exact_mut(width) {
            line.clear();
            line.extend_from_slice(row);
            box_blur(&line, row.iter_mut(), radius);
        }
        for column in 0..width {
            line.clear();
            line.extend(cells.iter().skip(column).step_by(width));
            box_blur(&line, cells.iter_mut().skip(column).step_by(width), radius);
        }
    }
}

/// The radii of the three boxes whose blurs add up to a Gaussian of `sigma`.
fn box_radii(sigma: f32) -> [usize; 3] {
    const BOXES: f32 = 3.;
    let ideal = (12. * sigma * sigma / BOXES + 1.).sqrt();
    let mut narrow = ideal.floor() as usize;
    if narrow.is_multiple_of(2) {
        narrow = narrow.saturating_sub(1);
    }
    let narrow_width = narrow as f32;
    // How many of the boxes take the narrow width for the variances to match.
    let narrow_boxes = ((12. * sigma * sigma
        - BOXES * narrow_width * narrow_width
        - 4. * BOXES * narrow_width
        - 3. * BOXES)
        / (-4. * narrow_width - 4.))
        .round();
    [0., 1., 2.].map(|index| {
        if index < narrow_boxes {
            narrow / 2
        } else {
            narrow / 2 + 1
        }
    })
}

/// Write to `into` the mean of each cell of `line` and its `radius`
/// neighbours on both sides, with nothing past the ends.
fn box_blur<'a>(line: &[f32], into: impl Iterator<Item = &'a mut f32>, radius: usize) {
    let span = (2 * radius + 1) as f32;
    let mut sum: f32 = line.iter().take(radius).sum();
    for (index, cell) in into.enumerate() {
        if let Some(entering) = line.get(index + radius) {
            sum += entering;
        }
        *cell = sum / span;
        if index >= radius {
            sum -= line[index - radius];
        }
    }
}

// endregion: --- Shadow

// region:    --- Support

/// A path of straight steps.
struct Polyline {
    points: Outline,
}

impl Polyline {
    fn new(start: [f32; 2]) -> Self {
        Self {
            points: vec![start],
        }
    }

    fn line_to(&mut self, point: [f32; 2]) {
        if self.points.last() != Some(&point) {
            self.points.push(point);
        }
    }

    /// A cubic curve from the last point to `end`, bent toward `a` then `b`.
    fn cubic_to(&mut self, a: [f32; 2], b: [f32; 2], end: [f32; 2]) {
        let Some(&start) = self.points.last() else {
            return;
        };
        for step in 1..=CURVE_STEPS {
            let t = step as f32 / CURVE_STEPS as f32;
            let u = 1. - t;
            let at = |axis: usize| {
                start[axis] * u.powi(3)
                    + a[axis] * 3. * u * u * t
                    + b[axis] * 3. * u * t * t
                    + end[axis] * t.powi(3)
            };
            self.points.push([at(0), at(1)]);
        }
    }
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::theme::meniscus::Meniscus;

    /// A 200×120 card with 40 px around it and frost's radius.
    fn card(pointer: Option<Pointer>) -> Card {
        Card {
            left: 40.,
            top: 40.,
            width: 200.,
            height: 120.,
            radius: 14.,
            pointer,
        }
    }

    fn alpha_at(pixels: &[u8], width: usize, x: usize, y: usize) -> u8 {
        pixels[(y * width + x) * 4 + 3]
    }

    #[test]
    fn test_theme_depth_margin_from_shadow_frost_needs_32_at_the_sides_and_44_below() -> Result<()>
    {
        // -- Setup & Fixtures
        let frost = Meniscus::default().frost;

        // -- Exec
        let margin = Margin::from_shadow(&frost.shadow);

        // -- Check
        // σ 16 reaches 32 px, and y +12 moves that reach down.
        assert_eq!(
            margin,
            Margin {
                top: 20.,
                right: 32.,
                bottom: 44.,
                left: 32.
            }
        );

        Ok(())
    }

    #[test]
    fn test_theme_depth_card_outline_without_a_nub_stays_on_the_card() -> Result<()> {
        // -- Exec
        let outline = card(None).outline();

        // -- Check
        assert!(
            outline
                .iter()
                .all(|&[x, y]| (40. ..=240.).contains(&x) && (40. ..=160.).contains(&y))
        );
        // The corners are rounded: no point sits in a corner of the box.
        assert!(outline.iter().all(|&[x, y]| x > 40.5 || y > 40.5));
        assert!(outline.iter().any(|&[_, y]| y == 160.));

        Ok(())
    }

    #[test]
    fn test_theme_depth_card_outline_nub_is_22_wide_and_stands_9_out_at_its_control() -> Result<()>
    {
        // -- Setup & Fixtures
        let nub = Meniscus::default().frost.nub;
        let above = card(Some(Pointer::new(150., nub, false)));
        let below = card(Some(Pointer::new(150., nub, true)));

        // -- Exec
        let (up, down) = (above.outline(), below.outline());

        // -- Check
        let highest = up
            .iter()
            .copied()
            .min_by(|a, b| a[1].total_cmp(&b[1]))
            .ok_or("Should have points")?;
        assert_eq!(highest, [190., 31.]);
        assert_eq!(above.nub_tip(), Some(190.));
        let out_of_edge: Vec<f32> = up
            .iter()
            .filter(|point| point[1] < 40.)
            .map(|point| point[0])
            .collect();
        assert!(out_of_edge.iter().all(|x| (179. ..=201.).contains(x)));
        // Mirrored for a control below the card.
        let lowest = down
            .iter()
            .copied()
            .max_by(|a, b| a[1].total_cmp(&b[1]))
            .ok_or("Should have points")?;
        assert_eq!(lowest, [190., 169.]);
        assert!(down.iter().all(|point| point[1] >= 40.));

        Ok(())
    }

    #[test]
    fn test_theme_depth_card_nub_tip_stays_on_the_straight_edge_near_a_corner() -> Result<()> {
        // -- Setup & Fixtures
        let nub = Meniscus::default().frost.nub;

        // -- Exec & Check
        // 14 px of corner and half the nub keep the tip 25 px from the side.
        assert_eq!(
            card(Some(Pointer::new(2., nub, false))).nub_tip(),
            Some(65.)
        );
        assert_eq!(
            card(Some(Pointer::new(900., nub, false))).nub_tip(),
            Some(215.)
        );
        let narrow = Card {
            width: 40.,
            ..card(Some(Pointer::new(20., nub, false)))
        };
        assert_eq!(narrow.nub_tip(), None);
        assert!(narrow.outline().iter().all(|point| point[1] >= 40.));

        Ok(())
    }

    #[test]
    fn test_theme_depth_inset_moves_every_edge_toward_the_inside() -> Result<()> {
        // -- Setup & Fixtures
        let outline = card(None).outline();

        // -- Exec
        let (inner, outer) = (inset(&outline, 0.5), inset(&outline, -0.5));

        // -- Check
        let bounds = |outline: &[[f32; 2]]| {
            let side = |axis: usize, most: fn(f32, f32) -> f32, start: f32| {
                outline.iter().map(|point| point[axis]).fold(start, most)
            };
            [
                side(0, f32::min, f32::MAX),
                side(1, f32::min, f32::MAX),
                side(0, f32::max, f32::MIN),
                side(1, f32::max, f32::MIN),
            ]
        };
        for (found, expected) in bounds(&inner).iter().zip([40.5, 40.5, 239.5, 159.5]) {
            assert!((found - expected).abs() < 0.01, "{found} vs {expected}");
        }
        for (found, expected) in bounds(&outer).iter().zip([39.5, 39.5, 240.5, 160.5]) {
            assert!((found - expected).abs() < 0.01, "{found} vs {expected}");
        }

        Ok(())
    }

    #[test]
    fn test_theme_depth_shadow_pixels_falls_below_the_card_and_never_under_it() -> Result<()> {
        // -- Setup & Fixtures
        let frost = Meniscus::default().frost;
        let shape = card(Some(Pointer::new(100., frost.nub, false)));
        let (width, height) = (280, 204);

        // -- Exec
        let pixels = shadow_pixels(&shape.outline(), [width, height], 1., &frost.shadow);

        // -- Check
        let width = width as usize;
        let at = |x, y| alpha_at(&pixels, width, x, y);
        // Nothing under the card or its nub, so the tint keeps its backdrop.
        for (x, y) in [(140, 100), (45, 45), (233, 153), (140, 41), (140, 35)] {
            assert_eq!(at(x, y), 0, "at {x}, {y}");
        }
        // Just under the bottom edge both layers show. The key layer's own
        // edge is 10.5 px further down, so it shows 74% of its 20%, and the
        // contact layer's is 0.5 px further, 57% of its 16%: 23% together.
        let below = at(140, 161);
        assert!((52..=64).contains(&below), "{below}");
        // The shadow is offset down, so 10 px out it is faintest above the
        // card, stronger at its sides, and strongest below it.
        assert!(at(60, 30) > 0);
        assert!(at(60, 30) < at(30, 100));
        assert!(at(30, 100) < at(140, 170));
        // It has faded out where the margin ends.
        for (x, y) in [(140, 203), (1, 100), (278, 100), (140, 20)] {
            assert!(at(x, y) <= 2, "at {x}, {y}: {}", at(x, y));
        }
        // Both layers are black, so the shadow is.
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[..3] == [0, 0, 0])
        );

        Ok(())
    }

    #[test]
    fn test_theme_depth_shadow_pixels_scales_with_the_output() -> Result<()> {
        // -- Setup & Fixtures
        let frost = Meniscus::default().frost;
        let shape = card(None).outline();

        // -- Exec
        let single = shadow_pixels(&shape, [280, 204], 1., &frost.shadow);
        let double = shadow_pixels(&shape, [560, 408], 2., &frost.shadow);

        // -- Check
        for (x, y) in [(140, 170), (20, 100), (140, 100), (250, 150)] {
            let (one, two) = (
                i16::from(alpha_at(&single, 280, x, y)),
                i16::from(alpha_at(&double, 560, 2 * x, 2 * y)),
            );
            assert!((one - two).abs() <= 3, "at {x}, {y}: {one} vs {two}");
        }

        Ok(())
    }

    #[test]
    fn test_theme_depth_blur_spreads_like_a_gaussian_of_that_sigma() -> Result<()> {
        // -- Setup & Fixtures
        // The left half of a square is covered, the right half is not.
        let side = 200;
        let mut cells: Vec<f32> = (0..side * side)
            .map(|index| if index % side < 100 { 1. } else { 0. })
            .collect();

        // -- Exec
        blur(&mut cells, [side, side], 16.);

        // -- Check
        // Along the middle row, a Gaussian edge is half at the edge, 84% one
        // σ inside, 16% one σ outside, and gone by three σ.
        let middle = &cells[100 * side..101 * side];
        for (x, expected) in [(100, 0.5), (84, 0.84), (116, 0.16), (148, 0.0)] {
            assert!(
                (middle[x] - expected).abs() < 0.03,
                "at {x}: {} vs {expected}",
                middle[x]
            );
        }

        Ok(())
    }
}

// endregion: --- Tests
