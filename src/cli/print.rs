//! Every line the command line prints: usage errors, command replies, and
//! test-mode results.
//!
//! Each function is one print site and carries its own exception to the print
//! ban in `clippy.toml`. Runtime diagnostics go through `log` instead.

use crate::Error;

// region:    --- Usage

#[expect(
    clippy::disallowed_macros,
    reason = "prints the usage error for a command line that could not be read"
)]
pub(super) fn usage_error(error: &Error) {
    eprintln!("{error}");
}

// endregion: --- Usage

// region:    --- Commands

#[expect(
    clippy::disallowed_macros,
    reason = "prints the shell's reply to a command, which is the command's output"
)]
pub(super) fn command_reply(payload: &[u8]) {
    print!("{}", String::from_utf8_lossy(payload));
    if !payload.ends_with(b"\n") {
        println!();
    }
}

#[expect(
    clippy::disallowed_macros,
    reason = "prints why a command failed, which is the command's output"
)]
pub(super) fn command_error(error: &Error) {
    eprintln!("rshell: {error}");
}

// endregion: --- Commands

// region:    --- Test modes

#[expect(
    clippy::disallowed_macros,
    reason = "prints a --smoke-test result for the person or script running it"
)]
pub(super) fn smoke_test_returned() {
    eprintln!("rshell smoke test: application returned normally");
}

#[expect(
    clippy::disallowed_macros,
    reason = "prints a --layer-shell-test result for the person or script running it"
)]
pub(super) fn layer_shell_test_opened(timeout_seconds: u64) {
    eprintln!("rshell layer-shell test: harness opened; timeout={timeout_seconds}s");
}

#[expect(
    clippy::disallowed_macros,
    reason = "prints a --layer-shell-test result for the person or script running it"
)]
pub(super) fn layer_shell_test_requesting_shutdown() {
    eprintln!("rshell layer-shell test: requesting shutdown");
}

#[expect(
    clippy::disallowed_macros,
    reason = "prints a --layer-shell-test result for the person or script running it"
)]
pub(super) fn layer_shell_test_failed(error: &Error) {
    eprintln!("rshell layer-shell test: {error}");
}

#[expect(
    clippy::disallowed_macros,
    reason = "prints a --capture-test result for the person or script running it"
)]
pub(super) fn capture_test_opened(timeout_seconds: u64) {
    eprintln!("rshell capture test: harness opened; timeout={timeout_seconds}s");
}

#[expect(
    clippy::disallowed_macros,
    reason = "prints a --capture-test result for the person or script running it"
)]
pub(super) fn capture_test_requesting_shutdown() {
    eprintln!("rshell capture test: requesting shutdown");
}

#[expect(
    clippy::disallowed_macros,
    reason = "prints a --capture-test result for the person or script running it"
)]
pub(super) fn capture_test_failed(error: &Error) {
    eprintln!("rshell capture test: {error}");
}

#[expect(
    clippy::disallowed_macros,
    reason = "prints a --capture-test result for the person or script running it"
)]
pub(super) fn capture_test_no_frame() {
    eprintln!("rshell capture test: no verified live frame was received");
}

// endregion: --- Test modes
