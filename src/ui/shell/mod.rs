//! The shell root: `ShellApp` and the windows it owns.
//!
//! - `root` holds `ShellApp`, its fields, and how it is built.
//! - `open` builds it and opens the bar surface.
//! - `windows` opens a child window once the current update has ended.
//! - `backdrop` measures what is behind each translucent surface.
//!
//! The other files each hold the part of `ShellApp`'s impl for one concern:
//!
//! - `appearance`: the tokens each surface draws with, raised for what is behind it.
//! - `clipboard`: clipboard history: its worker, its panel, and its entries.
//! - `clock`: the time and the date the bar shows.
//! - `commands`: requests from the command socket.
//! - `compositor`: the confirmed compositor state, the requests the views send, and the session's updates.
//! - `config`: the shell configuration: reading it, applying it, and the result of saving it.
//! - `devices`: brightness, volume, media, and Keep Awake.
//! - `diagnostics`: the report the Diagnostics page shows.
//! - `dock`: the dock's applications and their pins.
//! - `launcher`: the launcher's window, its catalog, and starting an application.
//! - `notifications`: the count of unread notifications.
//! - `outputs`: the outputs, and the bar surface on the one that carries it.
//! - `overview`: the overview panel's window and the capture behind its preview.
//! - `popups`: the popups: how one closes, its click target, and where a frost overlay sits and moves.
//! - `tray`: activating a tray item.
//! - `wallpaper`: the wallpaper: applying one, the slideshow, and the background surface of each output.

// region:    --- Modules

mod appearance;
mod clipboard;
mod clock;
mod commands;
mod compositor;
mod config;
mod devices;
mod diagnostics;
mod dock;
mod launcher;
mod notifications;
mod open;
mod outputs;
mod overview;
mod popups;
mod root;
mod tray;
mod wallpaper;
mod windows;

pub(in crate::ui) mod backdrop;

pub use open::open_shell;
pub(in crate::ui) use open::*;
pub(in crate::ui) use root::*;
pub(in crate::ui) use windows::*;

// endregion: --- Modules
