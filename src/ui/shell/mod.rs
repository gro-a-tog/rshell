//! The shell root: `ShellApp` and the windows it owns.
//!
//! - `root` holds `ShellApp`.
//! - `open` builds it and opens the bar surface.
//! - `windows` opens a child window once the current update has ended.
//! - `backdrop` measures what is behind each translucent surface.

// region:    --- Modules

mod open;
mod root;
mod windows;

pub(in crate::ui) mod backdrop;

pub use open::open_shell;
pub(in crate::ui) use open::*;
pub(in crate::ui) use root::*;
pub(in crate::ui) use windows::*;

// endregion: --- Modules
