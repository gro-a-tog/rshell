//! Where rshell's own Wayland surfaces connect.
//!
//! GPUI holds the shell's main connection. A helper that needs a connection
//! of its own opens another one to the same display: the click target and
//! the blur behind a popup, and the clipboard, capture, and software
//! brightness workers. The shell resolves that display once, when it starts,
//! and hands it to each helper, so that no helper reads the environment. A
//! shell built for a test has no display, and none of them connects.

use std::{ffi::OsString, os::unix::net::UnixStream, path::PathBuf};

use wayland_client::{ConnectError, Connection};

/// The socket of the Wayland display the shell runs on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisplaySocket(PathBuf);

/// Open a new connection to `display`, the shell's display if it has one,
/// for a worker that holds a connection of its own.
///
/// # Errors
///
/// Fails with [`ConnectError::NoCompositor`] when the shell has no display,
/// or the display's socket takes no connection. `Connection::connect_to_env`
/// reports the same for an environment that names no display, so a worker
/// that used to call it reports what it always did.
pub(crate) fn connect_to(display: Option<&DisplaySocket>) -> Result<Connection, ConnectError> {
    display
        .and_then(|display| display.connect().ok())
        .ok_or(ConnectError::NoCompositor)
}

impl DisplaySocket {
    /// The socket that `WAYLAND_DISPLAY` names, or `None` when the
    /// environment names no display.
    pub fn from_env() -> Option<Self> {
        Self::from_names(
            std::env::var_os("WAYLAND_DISPLAY"),
            std::env::var_os("XDG_RUNTIME_DIR"),
        )
    }

    /// The socket of the display called `display`, found the way libwayland
    /// finds it: an absolute path is the socket, and any other name is a file
    /// in `runtime_dir`.
    fn from_names(display: Option<OsString>, runtime_dir: Option<OsString>) -> Option<Self> {
        let display = PathBuf::from(display.filter(|name| !name.is_empty())?);
        if display.is_absolute() {
            return Some(Self(display));
        }
        let runtime_dir = PathBuf::from(runtime_dir?);
        runtime_dir
            .is_absolute()
            .then(|| Self(runtime_dir.join(display)))
    }

    /// Open a new connection to the display.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    pub(super) fn connect(&self) -> crate::Result<Connection> {
        Ok(Connection::from_socket(UnixStream::connect(&self.0)?)?)
    }
}

// region:    --- Test Support

/// A listener in a scratch directory that stands in for the compositor, for
/// the test of a helper that connects to the display it is handed.
#[cfg(test)]
pub(crate) struct Decoy {
    /// The socket to hand to the helper.
    pub socket: DisplaySocket,
    listener: std::os::unix::net::UnixListener,
    dir: PathBuf,
}

#[cfg(test)]
impl Decoy {
    /// A decoy in a directory of its own, named after `test`.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    pub fn new(test: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("rshell-decoy-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("wayland-decoy");
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            socket: DisplaySocket(path),
            listener,
            dir,
        })
    }

    /// Whether a client connects within `limit`. The connection is closed at
    /// once, so a client that waits for the compositor's answer fails
    /// instead of waiting on.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    pub fn connected_within(&self, limit: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + limit;
        loop {
            if self.listener.accept().is_ok() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

#[cfg(test)]
impl Drop for Decoy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// endregion: --- Test Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>; // For tests.

    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn test_services_display_socket_from_names_name_is_a_file_in_the_runtime_dir() -> Result<()> {
        // -- Exec
        let socket =
            DisplaySocket::from_names(Some("wayland-1".into()), Some("/run/user/7".into()));

        // -- Check
        assert_eq!(socket, Some(DisplaySocket("/run/user/7/wayland-1".into())));

        Ok(())
    }

    #[test]
    fn test_services_display_socket_from_names_absolute_path_is_the_socket() -> Result<()> {
        // -- Exec
        let socket = DisplaySocket::from_names(Some("/tmp/nested/wayland-2".into()), None);

        // -- Check
        assert_eq!(socket, Some(DisplaySocket("/tmp/nested/wayland-2".into())));

        Ok(())
    }

    #[test]
    fn test_services_display_socket_from_names_no_display_is_none() -> Result<()> {
        // -- Check
        assert_eq!(
            DisplaySocket::from_names(None, Some("/run/user/7".into())),
            None
        );
        assert_eq!(
            DisplaySocket::from_names(Some(OsString::new()), Some("/run/user/7".into())),
            None
        );
        // A name needs an absolute runtime directory to be found in.
        assert_eq!(
            DisplaySocket::from_names(Some("wayland-1".into()), None),
            None
        );
        assert_eq!(
            DisplaySocket::from_names(Some("wayland-1".into()), Some("run".into())),
            None
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    fn test_services_display_socket_connect_reaches_the_named_socket_only() -> Result<()> {
        // -- Setup & Fixtures
        // A listener in a scratch directory stands in for the compositor.
        let dir =
            std::env::temp_dir().join(format!("rshell-display-socket-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("wayland-decoy");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let socket = DisplaySocket::from_names(Some(path.clone().into()), None)
            .ok_or("Should take an absolute path")?;

        // -- Exec
        let connection = socket.connect();
        let accepted = listener.accept();
        std::fs::remove_dir_all(&dir)?;
        let gone = socket.connect();

        // -- Check
        assert!(connection.is_ok(), "Should connect to the decoy");
        assert!(accepted.is_ok(), "Should reach the decoy's listener");
        assert!(gone.is_err(), "Should fail once the socket is gone");

        Ok(())
    }
}

// endregion: --- Tests
