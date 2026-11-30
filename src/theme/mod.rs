//! The Meniscus theme: the single source of every visual value rshell draws.
//!
//! - `meniscus` holds the design language's token set with its provenance,
//!   and `motion` its durations, curves, and springs.
//! - `manifest` reads `tokens.toml`, which overrides any of those tokens.
//! - `contrast` finds the opacity a translucent material needs for its text
//!   to read over the worst backdrop, assumed or measured from the wallpaper.
//! - `tokens` resolves the set under the user's preferences into the values
//!   views draw with.
//! - `depth` works out the room a frost card's shadow needs, the card's
//!   outline with its nub, and the shadow's pixels.
//! - `materials` turns resolved tokens into GPUI styles and elements.
//! - `emoji_font` rebuilds the colour emoji font so that the text system
//!   draws emoji with it in text of every weight.
//! - `controls` draws the shapes that say what a control does: the toggle,
//!   the segmented control, the ghost button, the selection hug, and the
//!   focus ring.
//!
//! Everything except `materials` and `controls` is plain Rust, so it is
//! tested without a display.

// region:    --- Modules

mod color;
mod contrast;
mod depth;
mod meniscus;
mod motion;
mod preferences;
mod tokens;

pub mod controls;
pub mod emoji_font;
pub mod manifest;
pub mod materials;

pub use color::{Color, Opacity};
#[cfg(test)]
pub use color::{MIN_MARK_CONTRAST, MIN_TEXT_CONTRAST};
pub use contrast::{Backdrop, BlurTone};
pub use depth::{Card, Margin, Pointer};
pub use meniscus::Meniscus;
pub use motion::{CubicBezier, DockMotion, DragMotion};
pub use preferences::Preferences;
pub use tokens::{ControlState, MaterialType, Tokens};

// endregion: --- Modules
