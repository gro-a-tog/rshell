use derive_more::{Display, From};

pub type Result<T> = core::result::Result<T, Error>;

/// The crate error.
///
/// `Display` prints the readable message, not the `Debug` form. Error text is
/// shown in Diagnostics, Settings, and other panels: `Custom` prints its text,
/// and every other variant prints the error it wraps.
#[derive(Debug, Display, From)]
pub enum Error {
    #[from(String, &String, &str)]
    Custom(String),

    // -- Hyprland
    #[from]
    HyprlandIpc(crate::services::hyprland::IpcError),

    // -- Theme
    #[from]
    Tokens(crate::theme::manifest::Error),

    // -- Externals
    #[from]
    Io(std::io::Error),
    #[from]
    Json(serde_json::Error),
    #[from]
    Rustix(rustix::io::Errno),
    #[from]
    Wayland(wayland_client::backend::WaylandError),
    #[from]
    WaylandBind(wayland_client::globals::BindError),
    #[from]
    WaylandConnect(wayland_client::ConnectError),
    #[from]
    WaylandDispatch(wayland_client::DispatchError),
    #[from]
    WaylandGlobal(wayland_client::globals::GlobalError),
    #[from]
    Zbus(zbus::Error),
}

/// A cloneable copy of an [`Error`] for channel and state payloads.
///
/// `Error` cannot be `Clone` or `PartialEq`, because it wraps external errors
/// such as `std::io::Error`. A payload that must be either holds a `Failure`,
/// which keeps the error's readable message. `Display` prints that message.
#[derive(Clone, Debug, Display, Eq, PartialEq)]
pub struct Failure(String);

// region:    --- Custom

impl Error {
    pub fn custom(val: impl Into<String>) -> Self {
        Self::Custom(val.into())
    }

    pub fn custom_from_err(err: impl std::error::Error) -> Self {
        Self::Custom(err.to_string())
    }
}

// endregion: --- Custom

// region:    --- Error Boilerplate

impl std::error::Error for Error {}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self(error.to_string())
    }
}

impl From<&Error> for Failure {
    fn from(error: &Error) -> Self {
        Self(error.to_string())
    }
}

impl std::error::Error for Failure {}

// endregion: --- Error Boilerplate
