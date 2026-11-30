//! Live window capture: the worker that copies frames from the compositor.

// region:    --- Modules

mod controller;
mod frame;
mod hyprland;
mod status;
mod toplevel_mapping;

pub(crate) use controller::FRAME_QUEUE_CAPACITY;
pub use controller::{CaptureController, CaptureOptions};
pub use frame::{CapturePixelFormat, CapturedFrame};
pub(crate) use frame::{frame_to_render_image, frame_to_thumbnail};
pub use status::{CaptureRoute, CaptureStatus};

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;

// endregion: --- Modules
