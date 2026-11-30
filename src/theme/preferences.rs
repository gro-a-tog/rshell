//! Appearance preferences: the user's choices that change how tokens resolve.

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
