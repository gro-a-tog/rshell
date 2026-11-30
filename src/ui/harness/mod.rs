//! The windows of the test modes.
//!
//! - `capture_test` is the `--capture-test` window.
//! - `layer_shell` is the `--layer-shell-test` surface.
//! - `smoke` is the `--smoke-test` window.

// region:    --- Modules

mod smoke;

pub mod capture_test;
pub mod layer_shell;

pub use smoke::open_smoke_window;

// endregion: --- Modules
