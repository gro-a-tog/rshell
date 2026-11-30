//! The `rshell` command line.
//!
//! - `args` reads the arguments.
//! - `client` sends `ping`, `settings`, or `launcher` to the running shell.
//! - `launch` starts GPUI and opens what the run mode asks for.
//! - `print` holds every line the command line prints.
//! - `run` ties them together and decides the exit status.

// region:    --- Modules

mod args;
mod client;
mod launch;
mod print;
mod run;

#[cfg(test)]
pub(crate) use launch::load_emoji_fallback;
pub use run::run;

// endregion: --- Modules
