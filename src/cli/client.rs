//! The command socket client behind `rshell ping`, `rshell settings`, and
//! `rshell launcher`.
//!
//! It blocks the main thread on the socket, before GPUI starts.

use crate::{
    Result,
    services::command_server::{CommandMessage, connect_and_send},
};

/// Sends `command` to the running shell and returns its reply.
///
/// # Errors
///
/// Returns an error when no shell answers, or when the shell answers with an
/// `error:` reply. The error's text follows `rshell: ` on the line that
/// `rshell` prints before it exits with status 1.
pub(super) fn send(command: &str) -> Result<Vec<u8>> {
    let msg = CommandMessage::new(1, command.as_bytes());
    let resp = connect_and_send(&msg).map_err(|e| format!("command failed: {e}"))?;
    if resp.payload.starts_with(b"error:") {
        return Err(String::from_utf8_lossy(&resp.payload).into_owned().into());
    }
    Ok(resp.payload)
}
