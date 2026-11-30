//! The views: every surface rshell draws, the shell root that owns them, and
//! the windows of the test modes.
//!
//! - `shell` holds `ShellApp`, the root that owns the windows and the state
//!   the surfaces read.
//! - `bar`, `dock`, `osd`, `settings`, `system_menu`, `toast`, `tooltip`, and
//!   `workspace_drag` each hold one surface.
//! - `emerge` places a frost panel on its layer surface and moves it.
//! - `greeter` is the greetd login view.
//! - `harness` holds the windows of `--layer-shell-test` and `--capture-test`.

// region:    --- Modules

mod background;
mod bar;
mod clipboard;
mod diagnostics;
mod dock;
mod emerge;
mod launcher;
mod osd;
mod overview;
mod settings;
mod system_menu;
mod toast;
mod tooltip;
mod workspace_drag;

pub mod greeter;
pub mod harness;
pub mod shell;

#[cfg(test)]
mod scenario_tests;

// endregion: --- Modules
