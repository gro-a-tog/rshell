//! Runtime diagnostics through the `log` facade.
//!
//! `env_logger` writes the records to stderr. `RUST_LOG` replaces the default
//! filter, for example `RUST_LOG=rshell=debug`.

use env_logger::Env;

/// Installs the global logger.
///
/// Without `RUST_LOG`, the filter is `warn,rshell=info`: other crates report
/// warnings and errors, and rshell also reports lifecycle events.
///
/// Call this once, at the start of `main`, before anything logs.
///
/// # Panics
///
/// Panics if a global logger is already installed.
pub fn init() {
    env_logger::init_from_env(Env::default().default_filter_or("warn,rshell=info"));
}
