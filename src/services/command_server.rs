//! Local command server.
//!
//! Exposes a small versioned Unix socket for in-process actions. The socket
//! lives in a user-private runtime directory with restrictive permissions.
//! Only an allowlist of commands is accepted; no arbitrary execution.
//!
//! One rshell serves the socket at a time. A shell that starts while another
//! one answers on the socket leaves it alone and binds it once the other has
//! exited: see [`CommandServer::bind_when_free`]. Shells that start at the
//! same moment take turns at the socket through a lock file beside it: see
//! [`lock_for_bind`].

use log::{info, warn};
use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub type DispatchRequest = (String, std::sync::mpsc::Sender<String>);

/// Maximum message size (64 KiB).
pub const MAX_MESSAGE_SIZE: usize = 64 * 1024;

/// Read/write timeout for socket operations.
pub const SOCKET_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a server that found another rshell on the socket waits before it
/// tries to bind again. A person who restarts the shell does not notice a
/// quarter of a second, and one connection attempt in that time costs nothing.
const BIND_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// How long an idle server waits before it polls the listener again.
const IDLE_POLL: Duration = Duration::from_millis(1);

/// The wait after the first transient accept error. Each further error in a
/// row doubles it, up to `ACCEPT_RETRY_MAX`.
const ACCEPT_RETRY_MIN: Duration = Duration::from_millis(5);

/// The longest wait between accepts while an accept error persists.
const ACCEPT_RETRY_MAX: Duration = Duration::from_secs(1);

/// The shortest time between two warnings about transient accept errors.
const ACCEPT_WARNING_INTERVAL: Duration = Duration::from_secs(5);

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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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

/// Whether a server listens on the socket at `path`.
///
/// The connection attempt never blocks. A blocking one waits without limit
/// for room in the queue of a server that has stopped accepting, and a shell
/// that waits for the socket asks again and again.
///
/// # Errors
///
/// Fails when the attempt cannot be made, such as when the process is out of
/// file descriptors. The caller then knows nothing about the socket, and must
/// not treat it as stale.
fn is_served(path: &Path) -> io::Result<bool> {
    let address = SocketAddrUnix::new(path)?;
    let socket = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    // `EAGAIN` means that a server listens and its queue is full. Any other
    // error is read as it always was: nothing listens there.
    Ok(matches!(
        connect(&socket, &address),
        Ok(()) | Err(Errno::AGAIN)
    ))
}

/// Takes the lock a server holds from its look at the socket at `path` until
/// it has bound it, or returns `None` while another server holds the lock.
/// Closing the returned file gives the lock up.
///
/// Whether a server answers on the socket, and binding it, are two steps.
/// Without the lock, two servers that start together both find the socket
/// free. Then one fails with `EADDRINUSE`, or each removes a stale socket
/// file and binds, and the first serves a socket whose file is gone.
///
/// The lock is an advisory `flock` on a file beside the socket, named after
/// it with `.lock` at the end, as libwayland names the lock of a display
/// socket. `flock` belongs to the open file, so it also keeps two threads of
/// one process apart, which a `fcntl` lock does not. The attempt never blocks:
/// a server that finds the lock taken waits as it does for a socket that is
/// taken, and so never hangs on a holder that has stopped.
///
/// The file stays when the server exits. Were it removed, a server that had
/// opened it and one that created it anew would each lock a file of that
/// name.
///
/// # Errors
///
/// Fails when the file cannot be opened or created, or the lock cannot be
/// asked for.
fn lock_for_bind(path: &Path) -> io::Result<Option<OwnedFd>> {
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let file = open(
        Path::new(&lock_path),
        OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// The file of a bound socket: its path, and the device and inode that tell
/// whether the path still leads to that socket.
#[derive(Clone, Debug, Eq, PartialEq)]
struct SocketFile {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

impl SocketFile {
    /// The file at `path`, which a socket was just bound to.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn new(path: PathBuf) -> io::Result<Self> {
        let meta = std::fs::symlink_metadata(&path)?;
        Ok(Self {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    /// Removes the file, unless a different file has replaced it at its path.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn remove(&self) {
        if let Ok(meta) = std::fs::symlink_metadata(&self.path)
            && meta.dev() == self.dev
            && meta.ino() == self.ino
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// The socket file of the server that [`CommandServer::bind_when_free`]
/// bound, while that server lives. [`remove_served_socket`] reads it.
static SERVED: Mutex<Option<SocketFile>> = Mutex::new(None);

#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn served() -> MutexGuard<'static, Option<SocketFile>> {
    SERVED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Removes the socket file of the server that
/// [`CommandServer::bind_when_free`] bound, if that server still lives.
///
/// A server removes its socket file when it is dropped. This is for an exit
/// that drops nothing: rshell ends at once when it loses its display. The
/// next shell replaces a stale socket file at once, so a file that cannot be
/// removed is left without a report. A shell that only waits for the socket
/// bound none, and removes none.
pub fn remove_served_socket() {
    if let Some(socket) = served().take() {
        socket.remove();
    }
}

/// A command server that listens on a Unix socket.
pub struct CommandServer {
    listener: UnixListener,
    socket: SocketFile,
}

impl CommandServer {
    /// Binds the server at [`socket_path`] once no other rshell serves it.
    ///
    /// A Unix socket has no queue to wait in. While another rshell answers on
    /// the socket, this leaves the socket with it and tries again every
    /// [`BIND_RETRY_INTERVAL`]. A second rshell, such as one started by
    /// mistake beside the shell, therefore never takes the socket of the
    /// running shell, and a shell that starts while the old one still runs
    /// takes the socket when the old one exits.
    ///
    /// Returns `None` when `shutdown` receives a message, or its sender is
    /// dropped, before the socket is free.
    ///
    /// # Errors
    ///
    /// Fails when the first attempt cannot bind the socket for another
    /// reason, such as a runtime directory that other users can enter.
    /// Waiting for the socket is not an error, and neither is an attempt that
    /// finds the address in use or that fails during the wait: it is logged
    /// and made again.
    pub fn bind_when_free(shutdown: &Receiver<()>) -> crate::Result<Option<Self>> {
        let path = socket_path();
        let server = retry_bind(
            || Self::try_bind_at(path.clone()),
            |timeout| shutdown_requested(shutdown, timeout),
        )?;
        if let Some(server) = &server {
            server.record_served();
        }
        Ok(server)
    }

    /// Records this server's socket file for [`remove_served_socket`], until
    /// the server is dropped.
    fn record_served(&self) {
        *served() = Some(self.socket.clone());
    }

    /// Binds a server at `path`. Fails with `AddrInUse` when another server
    /// answers on the socket there.
    #[cfg(test)]
    pub fn bind_at(path: PathBuf) -> io::Result<Self> {
        Self::try_bind_at(path)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::AddrInUse, "command server already running")
        })
    }

    /// Binds a server at `path`, or returns `None` when another server
    /// answers on the socket there, or is at this moment finding out whether
    /// to bind it.
    ///
    /// A socket file that nothing listens on is stale, because the shell
    /// that bound it is gone. The new server replaces it at once. It holds
    /// the lock of [`lock_for_bind`] from the look at the socket until it
    /// has bound it, so that no other server replaces what it bound.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn try_bind_at(path: PathBuf) -> io::Result<Option<Self>> {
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
                if meta.uid() != uid {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "runtime directory not owned by current user",
                    ));
                }
            }
        }
        let Some(_lock) = lock_for_bind(&path)? else {
            return Ok(None);
        };
        if path.exists() {
            if is_served(&path)? {
                return Ok(None);
            }
            cleanup_socket(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        listener.set_nonblocking(true)?;
        Ok(Some(Self {
            listener,
            socket: SocketFile::new(path)?,
        }))
    }

    /// Accept one connection, handle it with dispatch, and return.
    /// Returns Ok even on per-client errors (listener stays alive).
    /// Each request gets a dedicated reply channel to avoid late-reply races.
    #[cfg(test)]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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

    /// Serves connections until `shutdown` receives a message or its sender
    /// is dropped.
    ///
    /// A transient accept error, such as running out of file descriptors,
    /// does not stop the server. It logs a warning at most once every
    /// `ACCEPT_WARNING_INTERVAL` and accepts again after a wait that doubles
    /// from `ACCEPT_RETRY_MIN` to `ACCEPT_RETRY_MAX` while the error persists.
    ///
    /// # Errors
    ///
    /// Returns the accept error when it leaves the listener unusable:
    /// `EBADF`, `EINVAL`, or `ENOTSOCK`.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    pub fn serve(
        &self,
        tx: &async_channel::Sender<DispatchRequest>,
        shutdown: Receiver<()>,
    ) -> io::Result<()> {
        serve_connections(
            || self.listener.accept().map(|(stream, _)| stream),
            |stream| {
                let _ = self.handle_stream(stream, tx);
            },
            |timeout| shutdown_requested(&shutdown, timeout),
        )
    }
}

/// Runs the bind loop behind [`CommandServer::bind_when_free`].
///
/// It calls `bind` until `bind` returns a server. After each `bind` that
/// found another server on the socket, it calls `wait` with how long to wait
/// before the next one, and stops with `Ok(None)` when `wait` returns true.
/// It logs the wait once, and logs once more when the wait ends with a
/// server.
///
/// An error of the first `bind` ends the loop, unless it says that the
/// address is in use. That one means that something bound the socket after
/// `bind` looked at it, such as an rshell that takes no lock, so the socket
/// is taken like any other. An error of a later `bind` does not end the loop
/// either, because it can pass. The loop logs the first error of a row,
/// waits as it does for another server, and calls `bind` again.
fn retry_bind(
    mut bind: impl FnMut() -> io::Result<Option<CommandServer>>,
    mut wait: impl FnMut(Duration) -> bool,
) -> crate::Result<Option<CommandServer>> {
    let mut first = true;
    let mut found_owner = false;
    let mut failing = false;
    loop {
        match bind() {
            Ok(Some(server)) => {
                if !first {
                    info!("rshell now owns the command socket and answers commands");
                }
                return Ok(Some(server));
            }
            Ok(None) => {
                failing = false;
                if !found_owner {
                    found_owner = true;
                    info!(
                        "another rshell owns the command socket and answers commands; \
                         this one takes over when it exits"
                    );
                }
            }
            Err(error) if first && error.kind() != io::ErrorKind::AddrInUse => {
                return Err(error.into());
            }
            Err(error) => {
                if !failing {
                    failing = true;
                    warn!("the command socket cannot be bound, retrying: {error}");
                }
            }
        }
        first = false;
        if wait(BIND_RETRY_INTERVAL) {
            return Ok(None);
        }
    }
}

/// Runs the accept loop behind [`CommandServer::serve`].
///
/// It hands each accepted stream to `handle`. Before every accept it calls
/// `wait` with how long to wait first, zero to only check, and stops with
/// `Ok(())` when `wait` returns true.
fn serve_connections(
    mut accept: impl FnMut() -> io::Result<UnixStream>,
    mut handle: impl FnMut(UnixStream),
    mut wait: impl FnMut(Duration) -> bool,
) -> io::Result<()> {
    let mut retry = AcceptRetry::default();
    let mut delay = Duration::ZERO;
    loop {
        if wait(delay) {
            return Ok(());
        }
        delay = match accept() {
            Ok(stream) => {
                retry.reset();
                handle(stream);
                Duration::ZERO
            }
            Err(error) => match AcceptFailure::from(&error) {
                AcceptFailure::Idle => {
                    retry.reset();
                    IDLE_POLL
                }
                AcceptFailure::Retry => Duration::ZERO,
                AcceptFailure::Transient => {
                    if let Some(unlogged) = retry.warning(Instant::now()) {
                        if unlogged == 0 {
                            warn!(
                                "the command socket cannot accept connections, retrying: {error}"
                            );
                        } else {
                            warn!(
                                "the command socket cannot accept connections, retrying: {error} ({unlogged} more failures since the last warning)"
                            );
                        }
                    }
                    retry.next_delay()
                }
                AcceptFailure::Unusable => return Err(error),
            },
        };
    }
}

/// Waits up to `timeout` for a shutdown message. Returns true when one
/// arrives or the sender is gone, since nothing could stop the server then.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn shutdown_requested(shutdown: &Receiver<()>, timeout: Duration) -> bool {
    match shutdown.recv_timeout(timeout) {
        Ok(()) | Err(RecvTimeoutError::Disconnected) => true,
        Err(RecvTimeoutError::Timeout) => false,
    }
}

/// What a failed accept means for the accept loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AcceptFailure {
    /// No connection is waiting.
    Idle,

    /// A signal interrupted the call, or a client gave up before the server
    /// accepted it. Accepting again at once is safe.
    Retry,

    /// The process or the system is short of a resource, such as file
    /// descriptors or memory. Accepting again can succeed later.
    Transient,

    /// The listener cannot accept any more connections.
    Unusable,
}

impl From<&io::Error> for AcceptFailure {
    fn from(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::WouldBlock => Self::Idle,
            io::ErrorKind::Interrupted
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset => Self::Retry,
            _ => match Errno::from_io_error(error) {
                Some(Errno::BADF | Errno::INVAL | Errno::NOTSOCK) => Self::Unusable,
                _ => Self::Transient,
            },
        }
    }
}

/// Paces accepts while transient errors persist, and limits how often the
/// accept loop warns about them.
#[derive(Debug, Default)]
struct AcceptRetry {
    /// The wait before the last retry, or zero when the last accept did not
    /// fail.
    delay: Duration,

    /// When the accept loop last warned.
    last_warning: Option<Instant>,

    /// Errors since the last warning that the accept loop did not log.
    unlogged: u32,
}

impl AcceptRetry {
    /// Returns how long to wait after one more transient error in a row.
    fn next_delay(&mut self) -> Duration {
        self.delay = if self.delay.is_zero() {
            ACCEPT_RETRY_MIN
        } else {
            (self.delay * 2).min(ACCEPT_RETRY_MAX)
        };
        self.delay
    }

    /// Decides whether a transient error at `now` gets a warning. Returns the
    /// number of errors left unlogged since the last warning when it does.
    fn warning(&mut self, now: Instant) -> Option<u32> {
        let due = self
            .last_warning
            .is_none_or(|last| now.saturating_duration_since(last) >= ACCEPT_WARNING_INTERVAL);
        if due {
            self.last_warning = Some(now);
            Some(std::mem::take(&mut self.unlogged))
        } else {
            self.unlogged = self.unlogged.saturating_add(1);
            None
        }
    }

    /// Ends a run of errors, so the next one waits `ACCEPT_RETRY_MIN` again.
    /// The warning limit carries on, so an error that comes and goes still
    /// logs at most once per interval.
    fn reset(&mut self) {
        self.delay = Duration::ZERO;
    }
}

impl Drop for CommandServer {
    fn drop(&mut self) {
        self.socket.remove();
        let mut served = served();
        if served.as_ref() == Some(&self.socket) {
            *served = None;
        }
    }
}

/// Connect to the command server and send a message.
pub fn connect_and_send(msg: &CommandMessage) -> io::Result<CommandMessage> {
    connect_and_send_at(&socket_path(), msg)
}

/// Connect to a command server at an explicit path.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
    use crate::services::test_log;
    use std::collections::VecDeque;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Arc, Barrier};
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
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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

        let _ = std::fs::remove_dir_all(&tmp_dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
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

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_serve_returns_unusable_listener_error() -> Result<()> {
        // -- Setup & Fixtures
        let tmp = std::env::temp_dir().join(format!("rshell-serve-unusable-{}", line!()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700))?;
        }
        let server = CommandServer::bind_at(tmp.join("unusable.sock"))?;
        // On Linux, a blocking accept on a listener shut down for reading
        // fails with EINVAL.
        server.listener.set_nonblocking(false)?;
        rustix::net::shutdown(&server.listener, rustix::net::Shutdown::Both)?;
        let (tx, _) = async_channel::bounded::<DispatchRequest>(1);
        let (shutdown_tx, shutdown_rx) = std::sync::mpsc::channel::<()>();
        let (result_tx, result_rx) = std::sync::mpsc::channel();

        // -- Exec
        std::thread::Builder::new().spawn(move || {
            let _ = result_tx.send(server.serve(&tx, shutdown_rx));
        })?;
        let result = result_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "Should stop serving within 5 s")?;
        drop(shutdown_tx);

        // -- Check
        let error = result.err().ok_or("Should stop with the accept error")?;
        assert_eq!(Errno::from_io_error(&error), Some(Errno::INVAL));
        let _ = std::fs::remove_dir_all(&tmp);

        Ok(())
    }

    #[test]
    fn test_services_command_server_serve_connections_backs_off_while_accept_fails() -> Result<()> {
        // -- Setup & Fixtures
        let (_client, stream) = UnixStream::pair()?;
        let mut accepts: VecDeque<io::Result<UnixStream>> = VecDeque::new();
        accepts.extend((0..10).map(|_| Err(Errno::MFILE.into())));
        accepts.push_back(Err(io::ErrorKind::WouldBlock.into()));
        accepts.push_back(Err(Errno::NFILE.into()));
        accepts.push_back(Ok(stream));
        accepts.push_back(Err(Errno::NOBUFS.into()));
        accepts.push_back(Err(Errno::INTR.into()));
        accepts.push_back(Err(Errno::CONNABORTED.into()));
        accepts.push_back(Err(Errno::BADF.into()));
        let mut handled = 0;
        let mut waits = Vec::new();

        // -- Exec
        let result = serve_connections(
            || {
                accepts
                    .pop_front()
                    .unwrap_or_else(|| Err(io::ErrorKind::WouldBlock.into()))
            },
            |_| handled += 1,
            |delay| {
                waits.push(delay);
                // Stop a loop that ignores the scripted EBADF.
                waits.len() > 50
            },
        );

        // -- Check
        let error = result.err().ok_or("Should stop with the EBADF error")?;
        assert_eq!(Errno::from_io_error(&error), Some(Errno::BADF));
        assert_eq!(handled, 1);
        // Ten EMFILE errors double the wait from 5 ms up to the 1 s cap. An
        // idle poll and an accepted connection each reset it to 5 ms, and
        // EINTR and ECONNABORTED retry at once.
        let expected: Vec<Duration> = [
            0, 5, 10, 20, 40, 80, 160, 320, 640, 1000, 1000, 1, 5, 0, 5, 0, 0,
        ]
        .into_iter()
        .map(Duration::from_millis)
        .collect();
        assert_eq!(waits, expected);

        Ok(())
    }

    #[test]
    fn test_services_command_server_accept_failure_from_classifies_errors() -> Result<()> {
        // -- Setup & Fixtures
        let cases = [
            (
                io::Error::from(io::ErrorKind::WouldBlock),
                AcceptFailure::Idle,
            ),
            (Errno::AGAIN.into(), AcceptFailure::Idle),
            (Errno::INTR.into(), AcceptFailure::Retry),
            (Errno::CONNABORTED.into(), AcceptFailure::Retry),
            (Errno::MFILE.into(), AcceptFailure::Transient),
            (Errno::NFILE.into(), AcceptFailure::Transient),
            (Errno::NOBUFS.into(), AcceptFailure::Transient),
            (Errno::NOMEM.into(), AcceptFailure::Transient),
            (Errno::BADF.into(), AcceptFailure::Unusable),
            (Errno::INVAL.into(), AcceptFailure::Unusable),
            (Errno::NOTSOCK.into(), AcceptFailure::Unusable),
        ];

        // -- Exec & Check
        for (error, expected) in cases {
            assert_eq!(AcceptFailure::from(&error), expected, "{error}");
        }

        Ok(())
    }

    #[test]
    fn test_services_command_server_accept_retry_warning_rate_limited() -> Result<()> {
        // -- Setup & Fixtures
        let start = Instant::now();
        let mut retry = AcceptRetry::default();

        // -- Exec
        let warnings: Vec<Option<u32>> = [0, 1000, 4900, 5000, 6000, 7000, 10_000, 10_100]
            .into_iter()
            .map(|millis| retry.warning(start + Duration::from_millis(millis)))
            .collect();

        // -- Check
        // A persistent error warns at most once per five seconds, and each
        // warning counts the errors it stood for.
        assert_eq!(
            warnings,
            vec![Some(0), None, None, Some(2), None, None, Some(2), None]
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_retry_bind_second_server_waits_and_the_first_keeps_answering()
    -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("wait-live")?;
        let sock = dir.join("rshell.sock");
        let first = CommandServer::bind_at(sock.clone())?;
        let (first_shutdown, first_thread) = serve_as(first, "first")?;

        // -- Exec
        // A second shell starts beside the first, as a test mode does.
        let second = Waiting::spawn(sock.clone())?;
        // Two waits: the second server found the socket taken, waited, and
        // found it taken again.
        second.waits.recv_timeout(Duration::from_secs(2))?;
        second.waits.recv_timeout(Duration::from_secs(2))?;
        let answered = ask(&sock)?;
        let second_outcome = second.outcome.try_recv();

        // -- Check
        assert_eq!(answered, "first");
        assert!(
            second_outcome.is_err(),
            "Should still wait for the socket beside a live server"
        );

        second.shutdown.send(())?;
        stop(&first_shutdown, first_thread)?;
        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_retry_bind_waiting_server_binds_when_the_first_exits()
    -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("wait-bind")?;
        let sock = dir.join("rshell.sock");
        let first = CommandServer::bind_at(sock.clone())?;
        let (first_shutdown, first_thread) = serve_as(first, "first")?;
        // The new shell starts while the old one still owns the socket.
        let second = Waiting::spawn(sock.clone())?;
        second.waits.recv_timeout(Duration::from_secs(2))?;

        // -- Exec
        // The old shell exits.
        stop(&first_shutdown, first_thread)?;
        let server = second
            .outcome
            .recv_timeout(Duration::from_secs(1))
            .map_err(|_| "Should bind within a second of the first server's exit")??
            .ok_or("Should bind the socket, not stop without it")?;
        let (second_shutdown, second_thread) = serve_as(server, "second")?;
        let answered = ask(&sock)?;

        // -- Check
        assert_eq!(answered, "second");

        stop(&second_shutdown, second_thread)?;
        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_retry_bind_replaces_a_stale_socket_at_once() -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("stale")?;
        let sock = dir.join("rshell.sock");
        // A shell that was killed leaves its socket file behind, and nothing
        // listens on it.
        drop(UnixListener::bind(&sock)?);
        let mut waits = 0;

        // -- Exec
        let server = retry_bind(
            || CommandServer::try_bind_at(sock.clone()),
            |_| {
                waits += 1;
                true
            },
        )?
        .ok_or("Should replace the stale socket")?;

        // -- Check
        assert_eq!(waits, 0, "Should not wait for a socket nobody serves");
        let (shutdown, thread) = serve_as(server, "new")?;
        assert_eq!(ask(&sock)?, "new");

        stop(&shutdown, thread)?;
        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_retry_bind_shutdown_ends_the_waiting() -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("wait-stop")?;
        let sock = dir.join("rshell.sock");
        let first = CommandServer::bind_at(sock.clone())?;
        let (first_shutdown, first_thread) = serve_as(first, "first")?;
        let second = Waiting::spawn(sock.clone())?;
        second.waits.recv_timeout(Duration::from_secs(2))?;

        // -- Exec
        // The waiting shell quits.
        second.shutdown.send(())?;
        let outcome = second
            .outcome
            .recv_timeout(Duration::from_secs(1))
            .map_err(|_| "Should stop waiting within a second of the shutdown")??;
        let answered = ask(&sock)?;

        // -- Check
        assert!(outcome.is_none(), "Should stop without a server");
        assert_eq!(answered, "first");

        stop(&first_shutdown, first_thread)?;
        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    fn test_services_command_server_retry_bind_waiting_server_binds_when_the_error_clears()
    -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("wait-error")?;
        let sock = dir.join("rshell.sock");
        // Another shell owns the socket.
        let mut first = Some(CommandServer::bind_at(sock.clone())?);
        let mut waits = 0;

        // -- Exec
        let (bound, logged) = test_log::logged_during(|| {
            retry_bind(
                || CommandServer::try_bind_at(sock.clone()),
                |_| {
                    waits += 1;
                    let changed = match waits {
                        // The server waits for the other shell. From now on
                        // a bind fails, because others can enter the
                        // directory.
                        1 => set_mode(&dir, 0o755),
                        // The bind failed, and the next one fails too.
                        2 => Ok(()),
                        // The error clears, and the other shell exits.
                        3 => {
                            first = None;
                            set_mode(&dir, 0o700)
                        }
                        // The socket is free, so a fourth wait is one too
                        // many.
                        _ => return true,
                    };
                    changed.is_err()
                },
            )
        });
        let server = bound?.ok_or("Should bind once the error clears")?;

        // -- Check
        assert_eq!(
            waits, 3,
            "Should wait once for the server and twice for the error"
        );
        let [warning] = logged.as_slice() else {
            return Err(format!("Should log a row of bind errors once: {logged:?}").into());
        };
        assert_eq!(warning.level, log::Level::Warn);
        assert_eq!(
            warning.text,
            "the command socket cannot be bound, retrying: \
             runtime directory has overly permissive permissions"
        );
        let (shutdown, thread) = serve_as(server, "second")?;
        assert_eq!(ask(&sock)?, "second");

        stop(&shutdown, thread)?;
        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    fn test_services_command_server_retry_bind_first_error_ends_without_a_wait() -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("first-error")?;
        let sock = dir.join("rshell.sock");
        set_mode(&dir, 0o755)?;
        let mut waits = 0;

        // -- Exec
        let bound = retry_bind(
            || CommandServer::try_bind_at(sock.clone()),
            |_| {
                waits += 1;
                true
            },
        );

        // -- Check
        let error = bound.err().ok_or("Should fail without a wait")?;
        assert_eq!(
            error.to_string(),
            "runtime directory has overly permissive permissions"
        );
        assert_eq!(waits, 0, "Should not wait after an error of the first bind");

        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_retry_bind_first_address_in_use_waits_and_then_binds()
    -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("first-in-use")?;
        let sock = dir.join("rshell.sock");
        // A file that is no socket holds the path. Nothing answers there and
        // a server leaves the file alone, so its first bind fails with
        // EADDRINUSE, as it does when something binds the path after the
        // server looked at it.
        std::fs::write(&sock, b"")?;
        let mut waits = 0;

        // -- Exec
        let (bound, logged) = test_log::logged_during(|| {
            retry_bind(
                || CommandServer::try_bind_at(sock.clone()),
                |_| {
                    waits += 1;
                    // The path is free before the second bind, so a second
                    // wait is one too many.
                    waits > 1 || std::fs::remove_file(&sock).is_err()
                },
            )
        });
        let server = bound?.ok_or("Should bind once the address is free")?;

        // -- Check
        assert_eq!(waits, 1, "Should wait once for the address");
        let [warning] = logged.as_slice() else {
            return Err(format!("Should log the address in use once: {logged:?}").into());
        };
        assert_eq!(warning.level, log::Level::Warn);
        assert_eq!(
            warning.text,
            "the command socket cannot be bound, retrying: Address already in use (os error 98)"
        );
        let (shutdown, thread) = serve_as(server, "late")?;
        assert_eq!(ask(&sock)?, "late");

        stop(&shutdown, thread)?;
        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_retry_bind_two_servers_at_once_one_binds_and_one_waits()
    -> Result<()> {
        // -- Setup & Fixtures
        const ROUNDS: usize = 400;
        let dir = private_dir("at-once")?;
        let sock = dir.join("rshell.sock");

        // -- Exec & Check
        for round in 0..ROUNDS {
            // Every other round starts with the socket file of a shell that
            // was killed, which a server removes before it binds. The rounds
            // between start with no socket file.
            let stale = round % 2 == 0;
            if stale {
                drop(UnixListener::bind(&sock)?);
            }
            let outcome = start_two_at_once(&sock)?;
            assert_eq!(
                outcome,
                AtOnce {
                    bound: 1,
                    waiting: 1,
                    path_leads_to_a_bound_socket: true,
                },
                "round {round}, stale socket file: {stale}"
            );
            assert!(!sock.exists(), "Should remove the socket with its server");
        }

        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_remove_served_socket_removes_only_the_served_socket()
    -> Result<()> {
        // -- Setup & Fixtures
        // Only this test touches the record of the served socket.
        let dir = private_dir("served")?;
        let sock = dir.join("rshell.sock");

        // -- Exec
        // The shell serves a socket and exits without dropping the server.
        let server = CommandServer::bind_at(sock.clone())?;
        server.record_served();
        remove_served_socket();
        let removed = !sock.exists();
        let forgotten = served().is_none();
        drop(server);
        // A server that was dropped is forgotten, so the socket that another
        // server bound at the same path afterwards stays.
        let first = CommandServer::bind_at(sock.clone())?;
        first.record_served();
        drop(first);
        let other = CommandServer::bind_at(sock.clone())?;
        remove_served_socket();
        let kept = sock.exists();

        // -- Check
        assert!(removed, "Should remove the served socket's file");
        assert!(forgotten, "Should forget the socket it removed");
        assert!(kept, "Should leave another server's socket alone");

        drop(other);
        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_lock_for_bind_one_holder_at_a_time() -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("lock")?;
        let sock = dir.join("rshell.sock");

        // -- Exec
        let held = lock_for_bind(&sock)?.ok_or("Should take a lock nobody holds")?;
        let second = lock_for_bind(&sock)?;
        // A server that finds the lock taken leaves the socket alone.
        let bound_meanwhile = CommandServer::try_bind_at(sock.clone())?;
        let socket_meanwhile = sock.exists();
        drop(held);
        let third = lock_for_bind(&sock)?;

        // -- Check
        assert!(second.is_none(), "Should not take a lock that is held");
        assert!(
            bound_meanwhile.is_none(),
            "Should not bind without the lock"
        );
        assert!(!socket_meanwhile, "Should not create the socket");
        assert!(third.is_some(), "Should take the lock once it is given up");
        let lock_file = std::fs::symlink_metadata(dir.join("rshell.sock.lock"))?;
        assert!(lock_file.is_file());
        assert_eq!(lock_file.permissions().mode() & 0o077, 0);

        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn test_services_command_server_try_bind_at_leaves_a_server_with_a_full_queue_alone()
    -> Result<()> {
        // -- Setup & Fixtures
        let dir = private_dir("full")?;
        let sock = dir.join("rshell.sock");
        // A server that has stopped accepting, such as a stopped process. Its
        // queue holds one connection and is full.
        let address = SocketAddrUnix::new(&sock)?;
        let listener = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )?;
        rustix::net::bind(&listener, &address)?;
        rustix::net::listen(&listener, 0)?;
        let _queued = UnixStream::connect(&sock)?;
        let probe = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        assert_eq!(
            connect(&probe, &address),
            Err(Errno::AGAIN),
            "Should have filled the queue"
        );
        let (bound_tx, bound_rx) = mpsc::channel();

        // -- Exec
        // On a thread, so that an attempt that blocks fails the test.
        let path = sock.clone();
        thread::Builder::new().spawn(move || {
            let _ = bound_tx.send(CommandServer::try_bind_at(path));
        })?;
        let bound = bound_rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "Should answer without waiting for room in the queue")??;

        // -- Check
        assert!(bound.is_none(), "Should leave the socket with its server");
        // The path still leads to the server whose queue is full.
        assert_eq!(connect(&probe, &address), Err(Errno::AGAIN));

        let _ = std::fs::remove_dir_all(&dir);

        Ok(())
    }

    // -- Test Support

    /// A server that tries to bind a socket on its own thread, as the shell's
    /// command socket thread does.
    struct Waiting {
        /// Hears each time the server found the socket taken.
        waits: Receiver<()>,

        /// Ends the server's wait.
        shutdown: Sender<()>,

        /// Hears how the bind ended.
        outcome: Receiver<crate::Result<Option<CommandServer>>>,
    }

    impl Waiting {
        fn spawn(path: PathBuf) -> Result<Self> {
            let (waits_tx, waits) = mpsc::channel();
            let (shutdown, shutdown_rx) = mpsc::channel::<()>();
            let (outcome_tx, outcome) = mpsc::channel();
            thread::Builder::new().spawn(move || {
                let bound = retry_bind(
                    || CommandServer::try_bind_at(path.clone()),
                    |timeout| {
                        let _ = waits_tx.send(());
                        shutdown_requested(&shutdown_rx, timeout)
                    },
                );
                let _ = outcome_tx.send(bound);
            })?;
            Ok(Self {
                waits,
                shutdown,
                outcome,
            })
        }
    }

    /// How two servers that started at the same moment on one path ended.
    #[derive(Debug, Eq, PartialEq)]
    struct AtOnce {
        /// How many bound the socket.
        bound: usize,

        /// How many found the socket taken, and were still waiting for it
        /// when the other one had bound it.
        waiting: usize,

        /// Whether the path led to the socket of a server that bound it. A
        /// server whose socket file another one removed serves a socket that
        /// no client can reach.
        path_leads_to_a_bound_socket: bool,
    }

    /// Starts two servers on `path` from two threads at the same moment, as
    /// two shells that start together do, and returns how they ended. The
    /// servers are dropped before it returns.
    ///
    /// A server that waits tries again at once, until one of the two has
    /// bound the socket. Both can wait at first: a stale socket answers for a
    /// moment, and the lock is held for a moment, when a `fork` of another
    /// test copied the file while it was open.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn start_two_at_once(path: &Path) -> Result<AtOnce> {
        // More tries than a copied file can outlast, and few enough to end a
        // round in which neither server ever binds.
        const TRIES: u32 = 100_000;
        let start = Arc::new(Barrier::new(2));
        let one_bound = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for _ in 0..2 {
            let start = Arc::clone(&start);
            let one_bound = Arc::clone(&one_bound);
            let path = path.to_owned();
            threads.push(thread::Builder::new().spawn(move || {
                let mut waits = 0;
                start.wait();
                let bound = retry_bind(
                    || CommandServer::try_bind_at(path.clone()),
                    |_| {
                        waits += 1;
                        thread::yield_now();
                        one_bound.load(Ordering::Acquire) || waits >= TRIES
                    },
                );
                if matches!(bound, Ok(Some(_))) {
                    one_bound.store(true, Ordering::Release);
                }
                bound
            })?);
        }
        let mut outcome = AtOnce {
            bound: 0,
            waiting: 0,
            path_leads_to_a_bound_socket: false,
        };
        let mut servers = Vec::new();
        for thread in threads {
            let bound = thread
                .join()
                .map_err(|_| "Should join the server's thread")?;
            match bound? {
                Some(server) => {
                    outcome.bound += 1;
                    servers.push(server);
                }
                None => outcome.waiting += 1,
            }
        }
        if let Ok(at_path) = std::fs::symlink_metadata(path) {
            outcome.path_leads_to_a_bound_socket = servers.iter().any(|server| {
                (server.socket.dev, server.socket.ino) == (at_path.dev(), at_path.ino())
            });
        }
        Ok(outcome)
    }

    /// A new directory for one test's socket, which only this user can enter.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn private_dir(name: &str) -> Result<PathBuf> {
        let dir = std::env::temp_dir().join(format!("rshell-cmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        set_mode(&dir, 0o700)?;
        Ok(dir)
    }

    /// Sets who can enter `dir`. A server binds a socket only in a directory
    /// that nobody else can enter, so `0o755` makes every bind there fail.
    fn set_mode(dir: &Path, mode: u32) -> io::Result<()> {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))
    }

    /// Serves `server` on a thread, and answers every dispatched command with
    /// `name`, so that a reply tells which server took the request. Returns
    /// what [`stop`] needs.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn serve_as(
        server: CommandServer,
        name: &'static str,
    ) -> Result<(Sender<()>, thread::JoinHandle<io::Result<()>>)> {
        let (tx, rx) = async_channel::bounded::<DispatchRequest>(1);
        let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>();
        // Ends when the serving thread drops its sender.
        thread::Builder::new().spawn(move || {
            while let Ok((_, reply)) = rx.recv_blocking() {
                let _ = reply.send(name.to_owned());
            }
        })?;
        let serving = thread::Builder::new().spawn(move || server.serve(&tx, shutdown_rx))?;
        Ok((shutdown_tx, serving))
    }

    /// Stops a server that [`serve_as`] started. The server is dropped with
    /// its thread, as when its shell exits.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    fn stop(shutdown: &Sender<()>, serving: thread::JoinHandle<io::Result<()>>) -> Result<()> {
        shutdown.send(())?;
        serving
            .join()
            .map_err(|_| "Should join the serving thread")??;
        Ok(())
    }

    /// Sends a dispatched command to the server at `path`, and returns the
    /// name of the server that answered: see [`serve_as`].
    fn ask(path: &Path) -> Result<String> {
        let reply = connect_and_send_at(path, &CommandMessage::new(1, b"settings"))?;
        Ok(String::from_utf8(reply.payload)?)
    }
}

// endregion: --- Tests
