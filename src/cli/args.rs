//! Reads the command line. Nothing here prints or exits.

use crate::ui::greeter;
use crate::{Error, Result};

const SMOKE_TEST_DEFAULT_SECONDS: u64 = 3;
const LAYER_SHELL_TEST_DEFAULT_SECONDS: u64 = 60;
const CAPTURE_TEST_DEFAULT_SECONDS: u64 = 30;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RunMode {
    Normal,
    SmokeTest,
    LayerShellTest,
    CaptureTest,
    Greeter,
}

/// The command line, read.
pub(super) struct Args {
    pub mode: RunMode,
    pub smoke_test_seconds: u64,
    pub layer_shell_test_seconds: u64,
    pub capture_test_seconds: u64,
    pub capture_target_app_id: Option<String>,
    pub greeter: Option<greeter::Config>,

    /// `ping`, `settings`, or `launcher`, when it is the whole command line.
    pub command: Option<String>,
}

impl Args {
    /// Reads the arguments that follow the program name.
    ///
    /// The command line keeps these quirks:
    ///
    /// - An argument that is not a flag is ignored.
    /// - A flag given twice takes its last value, and a `-seconds` flag is
    ///   read even when its mode is not chosen.
    /// - `--greeter` takes every argument after it.
    /// - `ping`, `settings`, and `launcher` are commands only as the whole
    ///   command line: `rshell ping extra` starts the shell.
    ///
    /// # Errors
    ///
    /// Returns the first argument that could not be read. The error's text is
    /// the line `rshell` prints before it exits with status 2.
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut mode = RunMode::Normal;
        let mut smoke_test_seconds = SMOKE_TEST_DEFAULT_SECONDS;
        let mut layer_shell_test_seconds = LAYER_SHELL_TEST_DEFAULT_SECONDS;
        let mut capture_test_seconds = CAPTURE_TEST_DEFAULT_SECONDS;
        let mut capture_target_app_id = None;
        let mut greeter = None;
        let mut command = None;
        let mut is_first = true;

        while let Some(argument) = args.next() {
            // An argument after a command means it is not the whole command line.
            command = None;
            match argument.as_str() {
                "--smoke-test" => mode = RunMode::SmokeTest,
                "--layer-shell-test" => mode = RunMode::LayerShellTest,
                "--capture-test" => mode = RunMode::CaptureTest,
                "--greeter" => {
                    let config = greeter::Config::from_args(args)
                        .map_err(|error| Error::custom(format!("rshell: {error}")))?;
                    greeter = Some(config);
                    mode = RunMode::Greeter;
                    break;
                }
                "--smoke-test-seconds" => {
                    smoke_test_seconds = seconds("--smoke-test-seconds", args.next())?;
                }
                "--layer-shell-test-seconds" => {
                    layer_shell_test_seconds = seconds("--layer-shell-test-seconds", args.next())?;
                }
                "--capture-test-seconds" => {
                    capture_test_seconds = seconds("--capture-test-seconds", args.next())?;
                }
                "--capture-app-id" => {
                    capture_target_app_id = Some(required("--capture-app-id", args.next())?);
                }
                "ping" | "settings" | "launcher" if is_first => command = Some(argument),
                _ => {}
            }
            is_first = false;
        }

        Ok(Self {
            mode,
            smoke_test_seconds,
            layer_shell_test_seconds,
            capture_test_seconds,
            capture_target_app_id,
            greeter,
            command,
        })
    }
}

// region:    --- Support

/// The value that follows `flag`.
fn required(flag: &str, value: Option<String>) -> Result<String> {
    value.ok_or_else(|| Error::custom(format!("{flag} requires a value")))
}

/// The number of seconds that follows `flag`.
fn seconds(flag: &str, value: Option<String>) -> Result<u64> {
    let value = required(flag, value)?;
    value
        .parse()
        .map_err(|_| Error::custom(format!("invalid {flag} value: {value}")))
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;

// endregion: --- Tests
