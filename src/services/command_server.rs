//! Local command server.
//!
#![allow(dead_code)]
//! S04 exposes a small versioned local socket/CLI for overview, controls,
//! notifications, and float mode. This module owns the socket lifecycle and
//! message framing; the coordinator (src/application.rs) owns the actions.
//!
//! This is a skeleton consulted by S04/S05. Same-process buttons call actions
//! directly; they do not spawn another shell process to toggle themselves.

use std::io::{self, Read, Write};

/// A single framed command message.
#[derive(Clone, Debug)]
pub struct CommandMessage {
    pub version: u16,
    pub payload: Vec<u8>,
}

impl CommandMessage {
    pub const MAX_SIZE: usize = 64 * 1024;

    pub fn new(version: u16, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            version,
            payload: payload.into(),
        }
    }
}

/// Reads one length-prefixed command message from `io`.
pub fn read_message<R: Read>(mut io: R) -> io::Result<Option<CommandMessage>> {
    let mut len_buf = [0u8; 4];
    match io.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(ref e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > CommandMessage::MAX_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "command message too large",
        ));
    }
    let mut payload = vec![0u8; len];
    io.read_exact(&mut payload)?;
    Ok(Some(CommandMessage::new(1, payload)))
}

/// Writes one length-prefixed command message to `io`.
pub fn write_message<W: Write>(mut io: W, message: &CommandMessage) -> io::Result<()> {
    io.write_all(&(message.payload.len() as u32).to_le_bytes())?;
    io.write_all(&message.payload)?;
    io.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_message() {
        let mut buf = Vec::new();
        let msg = CommandMessage::new(1, b"ping");
        write_message(&mut buf, &msg).unwrap();
        let mut reader = std::io::Cursor::new(buf);
        let back = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(back.version, 1);
        assert_eq!(back.payload, b"ping");
    }

    #[test]
    fn empty_stream_returns_none() {
        let mut reader = std::io::Cursor::new(Vec::<u8>::new());
        assert!(read_message(&mut reader).unwrap().is_none());
    }
}
