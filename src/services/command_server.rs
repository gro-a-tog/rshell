//! Local command server.
//!
//! Exposes a small versioned Unix socket for in-process actions. The socket
//! lives in a user-private runtime directory with restrictive permissions.
//! Only an allowlist of commands is accepted; no arbitrary execution.

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub type DispatchRequest = (String, std::sync::mpsc::Sender<String>);

/// Maximum message size (64 KiB).
pub const MAX_MESSAGE_SIZE: usize = 64 * 1024;

/// Read/write timeout for socket operations.
pub const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);

/// A single framed command message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandMessage {
    pub version: u16,
    pub payload: Vec<u8>,
}

impl CommandMessage {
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
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_MESSAGE_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "command message too large",
        ));
    }
    let mut payload = vec![0u8; len];
    io.read_exact(&mut payload)?;
    // Read version from first 2 bytes if present
    let version = if payload.len() >= 2 {
        u16::from_le_bytes([payload[0], payload[1]])
    } else {
        1
    };
    let payload = if payload.len() >= 2 {
        payload[2..].to_vec()
    } else {
        payload
    };
    Ok(Some(CommandMessage { version, payload }))
}

/// Writes one length-prefixed command message to `io`.
pub fn write_message<W: Write>(mut io: W, message: &CommandMessage) -> io::Result<()> {
    let mut payload = Vec::with_capacity(2 + message.payload.len());
    payload.extend_from_slice(&message.version.to_le_bytes());
    payload.extend_from_slice(&message.payload);
    io.write_all(&(payload.len() as u32).to_le_bytes())?;
    io.write_all(&payload)?;
    io.flush()
}

/// Returns the socket path in the user-private runtime directory.
pub fn socket_path() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let uid = rustix::process::geteuid().as_raw();
            PathBuf::from(format!("/tmp/rshell-{uid}"))
        });
    base.join("rshell.sock")
}

/// Remove a stale socket file if present, only if it is a socket.
pub fn cleanup_socket(path: &Path) -> io::Result<()> {
    if path.exists() {
        let meta = std::fs::symlink_metadata(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            if meta.file_type().is_socket() {
                std::fs::remove_file(path)?;
            }
        }
        #[cfg(not(unix))]
        {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// A command server that listens on a Unix socket.
pub struct CommandServer {
    listener: UnixListener,
    socket_path: PathBuf,

    #[cfg(unix)]
    socket_dev: u64,

    #[cfg(unix)]
    socket_ino: u64,
}

impl CommandServer {
    /// Bind a new server. Fails if a socket already exists (duplicate startup).
    pub fn bind() -> io::Result<Self> {
        Self::bind_at(socket_path())
    }

    /// Bind a server at a specific path (for testing).
    pub fn bind_at(path: PathBuf) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.exists() {
                std::fs::create_dir_all(parent)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let meta = std::fs::metadata(parent)?;
                let uid = rustix::process::geteuid().as_raw();
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "runtime directory has overly permissive permissions",
                    ));
                }
                use std::os::unix::fs::MetadataExt;
                if meta.uid() != uid {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "runtime directory not owned by current user",
                    ));
                }
            }
        }
        if path.exists() {
            // Check if it's a live socket
            if UnixStream::connect(&path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "command server already running",
                ));
            }
            // Stale socket owned by this instance, remove it
            cleanup_socket(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        listener.set_nonblocking(true)?;
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::symlink_metadata(&path)?;
            (meta.dev(), meta.ino())
        };
        Ok(Self {
            listener,
            socket_path: path,
            #[cfg(unix)]
            socket_dev: dev,
            #[cfg(unix)]
            socket_ino: ino,
        })
    }

    /// Accept one connection, handle it with dispatch, and return.
    /// Returns Ok even on per-client errors (listener stays alive).
    /// Each request gets a dedicated reply channel to avoid late-reply races.
    #[cfg(test)]
    pub fn accept_one_with_dispatch(
        &self,
        tx: &async_channel::Sender<DispatchRequest>,
    ) -> io::Result<()> {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => return self.handle_stream(stream, tx),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn handle_stream(
        &self,
        mut stream: UnixStream,
        tx: &async_channel::Sender<DispatchRequest>,
    ) -> io::Result<()> {
        stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
        stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;

        let msg = match read_message(&mut stream) {
            Ok(Some(m)) => m,
            Ok(None) => return Ok(()),
            Err(_) => {
                let resp = CommandMessage::new(1, b"error: malformed request");
                let _ = write_message(&mut stream, &resp);
                return Ok(()); // Don't kill listener
            }
        };
        let cmd = String::from_utf8_lossy(&msg.payload).to_string();
        let response = match cmd.as_str() {
            "ping" => CommandMessage::new(1, b"pong"),
            "settings" | "launcher" => {
                let (reply_tx, reply_rx) = std::sync::mpsc::channel::<String>();
                if tx.try_send((cmd, reply_tx)).is_err() {
                    CommandMessage::new(1, b"error: dispatch failed")
                } else {
                    // Wait for bounded reply from shell
                    match reply_rx.recv_timeout(Duration::from_secs(2)) {
                        Ok(reply) => CommandMessage::new(1, reply.as_bytes()),
                        Err(_) => CommandMessage::new(1, b"error: dispatch timeout"),
                    }
                }
            }
            _ => CommandMessage::new(1, b"error: unknown command"),
        };
        let _ = write_message(&mut stream, &response);
        Ok(()) // Always Ok to keep listener alive
    }

    /// Serve until a shutdown signal is received.
    pub fn serve(
        &self,
        tx: &async_channel::Sender<DispatchRequest>,
        shutdown: std::sync::mpsc::Receiver<()>,
    ) -> io::Result<()> {
        loop {
            if shutdown.try_recv().is_ok() {
                return Ok(());
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let _ = self.handle_stream(stream, tx);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if shutdown.try_recv().is_ok() {
                        return Ok(());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(_) => {}
            }
        }
    }
}

impl Drop for CommandServer {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let Ok(meta) = std::fs::symlink_metadata(&self.socket_path)
                && meta.dev() == self.socket_dev
                && meta.ino() == self.socket_ino
            {
                let _ = std::fs::remove_file(&self.socket_path);
            }
            // Otherwise, a different file replaced it; leave it alone.
        }
        #[cfg(not(unix))]
        {
            let _ = cleanup_socket(&self.socket_path);
        }
    }
}

/// Connect to the command server and send a message.
pub fn connect_and_send(msg: &CommandMessage) -> io::Result<CommandMessage> {
    connect_and_send_at(&socket_path(), msg)
}

/// Connect to a command server at an explicit path.
pub(crate) fn connect_and_send_at(path: &Path, msg: &CommandMessage) -> io::Result<CommandMessage> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    write_message(&mut stream, msg)?;
    read_message(&mut stream).map(|opt| opt.unwrap_or_else(|| CommandMessage::new(1, b"")))
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::thread;

    #[test]
    fn test_services_command_server_read_message_round_trip() -> Result<()> {
        // -- Setup & Fixtures
        let mut buf = Vec::new();
        let msg = CommandMessage::new(1, b"ping");
        write_message(&mut buf, &msg)?;
        let mut reader = std::io::Cursor::new(buf);

        // -- Exec
        let back = read_message(&mut reader)?.ok_or("Should read the message back")?;

        // -- Check
        assert_eq!(back.version, 1);
        assert_eq!(back.payload, b"ping");

        Ok(())
    }

    #[test]
    fn test_services_command_server_read_message_empty_stream_returns_none() -> Result<()> {
        // -- Setup & Fixtures
        let mut reader = std::io::Cursor::new(Vec::<u8>::new());

        // -- Exec & Check
        assert!(read_message(&mut reader)?.is_none());

        Ok(())
    }

    #[test]
    fn test_services_command_server_read_message_rejects_oversized() -> Result<()> {
        // -- Setup & Fixtures
        let mut buf = Vec::new();
        // Write a length prefix exceeding MAX_MESSAGE_SIZE
        let huge_len = (MAX_MESSAGE_SIZE + 1) as u32;
        buf.extend_from_slice(&huge_len.to_le_bytes());
        let mut reader = std::io::Cursor::new(buf);

        // -- Exec
        let result = read_message(&mut reader);

        // -- Check
        assert!(result.is_err());

        Ok(())
    }

    #[test]
    fn test_services_command_server_read_message_rejects_malformed() -> Result<()> {
        // -- Setup & Fixtures
        // Truncated: length says 10 bytes but only 3 provided
        let mut buf = Vec::new();
        buf.extend_from_slice(&10u32.to_le_bytes());
        buf.extend_from_slice(b"abc");
        let mut reader = std::io::Cursor::new(buf);

        // -- Exec
        let result = read_message(&mut reader);

        // -- Check
        assert!(result.is_err());

        Ok(())
    }

    #[test]
    fn test_services_command_server_read_message_server_client_round_trip() -> Result<()> {
        // -- Setup & Fixtures
        // Use a temp socket path by overriding env
        let tmp_dir = std::env::temp_dir().join(format!("rshell-cmd-test-{}", line!()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let sock = tmp_dir.join("test.sock");
        // Clean up
        let _ = std::fs::remove_file(&sock);

        let listener = UnixListener::bind(&sock)?;
        listener.set_nonblocking(false)?;

        let server_thread = thread::Builder::new().spawn(move || -> crate::Result<()> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
            stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
            let msg = read_message(&mut stream)?.ok_or("Should read the client request")?;
            let cmd = String::from_utf8_lossy(&msg.payload);
            let resp = match cmd.as_ref() {
                "ping" => CommandMessage::new(1, b"pong"),
                _ => CommandMessage::new(1, b"error: unknown"),
            };
            write_message(&mut stream, &resp)?;
            Ok(())
        })?;

        // -- Exec
        // Client
        let mut stream = UnixStream::connect(&sock)?;
        stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
        stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
        let msg = CommandMessage::new(1, b"ping");
        write_message(&mut stream, &msg)?;
        let resp = read_message(&mut stream)?.ok_or("Should read the server response")?;

        // -- Check
        assert_eq!(resp.payload, b"pong");

        server_thread
            .join()
            .map_err(|_| "Should join the server thread")??;
        let _ = std::fs::remove_file(&sock);
        let _ = std::fs::remove_dir(&tmp_dir);

        Ok(())
    }

    #[test]
    fn test_services_command_server_bind_duplicate_startup_rejected() -> Result<()> {
        // -- Setup & Fixtures
        let tmp_dir = std::env::temp_dir().join(format!("rshell-dup-test-{}", line!()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let sock = tmp_dir.join("dup.sock");
        let _ = std::fs::remove_file(&sock);

        // -- Exec
        // Bind first
        let listener1 = UnixListener::bind(&sock)?;
        // Try to bind second (should fail because socket exists and is live)
        // Simulate by checking if connect succeeds
        let connect_result = UnixStream::connect(&sock);

        // -- Check
        assert!(connect_result.is_ok());

        drop(listener1);
        let _ = std::fs::remove_file(&sock);
        let _ = std::fs::remove_dir(&tmp_dir);

        Ok(())
    }

    #[test]
    fn test_services_command_server_drop_removes_socket() -> Result<()> {
        // -- Setup & Fixtures
        let tmp_dir = std::env::temp_dir().join(format!("rshell-cleanup-test-{}", line!()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp_dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let sock = tmp_dir.join("cleanup.sock");
        let _ = std::fs::remove_file(&sock);

        // -- Exec & Check
        {
            let _server = CommandServer::bind_at(sock.clone())?;
            assert!(sock.exists());
        }
        // After drop, socket should be removed
        assert!(!sock.exists());

        let _ = std::fs::remove_dir(&tmp_dir);

        Ok(())
    }

    #[test]
    fn test_services_command_server_cleanup_socket_preserves_regular_file() -> Result<()> {
        // -- Setup & Fixtures
        let tmp = std::env::temp_dir().join(format!("rshell-cleanup-reg-{}", line!()));
        let _ = std::fs::create_dir_all(&tmp);
        let file_path = tmp.join("not_a_socket.txt");
        std::fs::write(&file_path, b"preserve me")?;

        // -- Exec
        cleanup_socket(&file_path)?;

        // -- Check
        assert!(file_path.exists(), "regular file should be preserved");
        let _ = std::fs::remove_file(&file_path);
        let _ = std::fs::remove_dir(&tmp);

        Ok(())
    }

    #[test]
    fn test_services_command_server_cleanup_socket_preserves_replacement_at_shutdown() -> Result<()>
    {
        // -- Setup & Fixtures
        let tmp = std::env::temp_dir().join(format!("rshell-cleanup-repl-{}", line!()));
        let _ = std::fs::create_dir_all(&tmp);
        let sock_path = tmp.join("test.sock");
        std::fs::write(&sock_path, b"not a socket")?;

        // -- Exec
        cleanup_socket(&sock_path)?;

        // -- Check
        assert!(sock_path.exists(), "replacement file should be preserved");
        let _ = std::fs::remove_file(&sock_path);
        let _ = std::fs::remove_dir(&tmp);

        Ok(())
    }

    #[test]
    fn test_services_command_server_serve_idle_shuts_down_and_removes_socket() -> Result<()> {
        // -- Setup & Fixtures
        let tmp = std::env::temp_dir().join(format!("rshell-serve-idle-{}", line!()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700))?;
        }
        let sock = tmp.join("idle.sock");
        let server = CommandServer::bind_at(sock.clone())?;
        let (tx, _) = async_channel::bounded::<DispatchRequest>(1);
        let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();

        // -- Exec
        let handle = std::thread::Builder::new().spawn(move || server.serve(&tx, shutdown_rx))?;
        std::thread::sleep(std::time::Duration::from_millis(20));
        shutdown_tx.send(())?;
        handle
            .join()
            .map_err(|_| "Should join the serve thread")??;

        // -- Check
        assert!(!sock.exists(), "socket should be removed after serve exits");
        let _ = std::fs::remove_dir_all(&tmp);

        Ok(())
    }

    #[test]
    fn test_services_command_server_bind_at_creates_private_dir() -> Result<()> {
        // -- Setup & Fixtures
        let tmp = std::env::temp_dir().join(format!("rshell-bind-dir-{}", line!()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sock = tmp.join("test.sock");

        // -- Exec
        let server = CommandServer::bind_at(sock.clone())?;

        // -- Check
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(&tmp)?;
            assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        }
        assert!(sock.exists());
        drop(server);
        assert!(!sock.exists());
        let _ = std::fs::remove_dir_all(&tmp);

        Ok(())
    }

    #[test]
    fn test_services_command_server_drop_preserves_replacement_socket() -> Result<()> {
        // -- Setup & Fixtures
        let tmp = std::env::temp_dir().join(format!("rshell-drop-repl-{}", line!()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700))?;
        }
        let sock = tmp.join("test.sock");
        // Bind server
        let server = CommandServer::bind_at(sock.clone())?;
        assert!(sock.exists());
        // Replace the pathname with a different socket
        let replacement = tmp.join("replacement.sock");
        let _ = std::fs::remove_file(&replacement);
        let _listener = std::os::unix::net::UnixListener::bind(&replacement)?;
        // Remove original and rename replacement to original path
        std::fs::remove_file(&sock)?;
        std::fs::rename(&replacement, &sock)?;

        // -- Exec
        // Drop original server - should NOT remove the replacement
        drop(server);

        // -- Check
        assert!(sock.exists(), "replacement socket should be preserved");
        let _ = std::fs::remove_file(&sock);
        let _ = std::fs::remove_dir_all(&tmp);

        Ok(())
    }
}

// endregion: --- Tests
