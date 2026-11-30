// region:    --- Modules

mod app;
// S03 plain-Rust state and coordination. Later milestones consume this API.
mod application;
mod capture;
mod cli;
mod domain;
mod error;
mod greeter;
mod layer_shell;
mod logging;
mod services;
// S05 Meniscus material tokens and motion. Consumed by S06+ views.
mod theme;
// S06 top bar and keyboard behavior. Depends on S01/S03/S04/S05.
mod top_bar;

use error::{Error, Failure, Result};

// endregion: --- Modules

use std::process::ExitCode;

fn main() -> ExitCode {
    cli::run(std::env::args().skip(1))
}
