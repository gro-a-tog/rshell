//! Live window capture: the worker that copies frames from the compositor,
//! and the `--capture-test` window that shows them.

// region:    --- Modules

mod controller;
mod frame;
mod harness;
mod hyprland;
mod status;
mod toplevel_mapping;

pub use controller::{CaptureController, CaptureOptions};
pub use frame::{CapturePixelFormat, CapturedFrame};
pub(crate) use frame::{frame_to_render_image, frame_to_thumbnail};
pub use harness::open;
pub use status::{CaptureRoute, CaptureStatus};

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;

// endregion: --- Modules
