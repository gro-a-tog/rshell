//! Offline application scenarios.
//!
//! These tests exercise the production shell state, Settings workflow, local
//! command socket, and notification history without a compositor or session
//! bus. Live compositor acceptance remains a separate gate.
//!
//! Each file holds the scenarios of one surface, and `support` holds what
//! they share.

// region:    --- Modules

mod background;
mod bar;
mod clipboard;
mod diagnostics;
mod dock;
mod emerge;
mod fonts;
mod launcher;
mod osd;
mod overview;
mod settings;
mod shell;
mod support;
mod system_menu;
mod toast;
mod tooltip;

// endregion: --- Modules
