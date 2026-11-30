// region:    --- Modules

// S03 plain-Rust state and coordination. Later milestones consume this API.
mod application;
mod capture;
mod cli;
mod domain;
mod error;
mod logging;
mod services;
// S05 Meniscus material tokens and motion. Consumed by S06+ views.
mod theme;
// The views. Depends on the services and the theme.
mod ui;

use error::{Error, Failure, Result};

// endregion: --- Modules

use std::process::ExitCode;

fn main() -> ExitCode {
    cli::run(std::env::args().skip(1))
}
