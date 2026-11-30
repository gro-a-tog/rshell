//! The shell root: `ShellApp` and the windows it owns.

// region:    --- Modules

pub(in crate::ui) mod backdrop;
mod root;

pub(in crate::ui) use root::*;
pub use root::{open_shell, open_smoke_window};

// endregion: --- Modules
