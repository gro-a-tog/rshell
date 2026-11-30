//! Where rshell's own Wayland surfaces connect.
//!
//! GPUI holds the shell's main connection. A helper that needs a surface of
//! its own, such as the click target behind a popup, opens another
//! connection to the same display. The shell resolves that display once,
//! when it starts, and hands it to each helper, so that no helper reads the
//! environment. A shell built for a test has no display, and starts no helper.

use std::{ffi::OsString, os::unix::net::UnixStream, path::PathBuf};

use wayland_client::Connection;

/// The socket of the Wayland display the shell runs on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisplaySocket(PathBuf);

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
    pub(super) fn connect(&self) -> crate::Result<Connection> {
        Ok(Connection::from_socket(UnixStream::connect(&self.0)?)?)
    }
}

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
