//! Appearance preferences: the user's choices that change how tokens resolve.

use crate::theme::color::Opacity;

/// Runtime appearance preferences.
///
/// Transparency is decoration, never structure. Every preference keeps the
/// same layout and actions; only material solidity, edges, and corners change.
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

    /// The least glass tint opacity, or `None` for the token's. The contrast
    /// rule raises it as far as the text on glass needs, never lower.
    pub glass_opacity: Option<Opacity>,

    /// The least frost tint opacity, or `None` for the token's. The contrast
    /// rule raises it as far as the text on frost needs, never lower.
    pub frost_opacity: Option<Opacity>,

    /// The least radius of a concentric inner corner in px, or `None` for
    /// the token's.
    pub min_corner_radius: Option<u8>,
}
