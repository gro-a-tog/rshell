use std::fmt;

/// The capture path used by the S02 adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureRoute {
    /// Hyprland's per-window image copy capture protocol.
    ImageCopy,

    /// The deprecated output screencopy protocol.
    ScreencopyOutput,
}

impl fmt::Display for CaptureRoute {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ImageCopy => formatter.write_str("ext_image_copy_capture_v1"),
            Self::ScreencopyOutput => formatter.write_str("zwlr_screencopy_manager_v1"),
        }
    }
}

/// A status event from the capture worker.
#[derive(Clone, Debug)]
pub enum CaptureStatus {
    Starting,
    RouteSelected {
        route: CaptureRoute,
        label: String,
    },
    TargetSelected {
        app_id: Option<String>,
        title: Option<String>,
        identifier: Option<String>,
    },

    /// One toplevel has been discovered.
    ToplevelDiscovered,
    Warning(String),
    SourceClosed,
    Error(crate::Failure),

    /// Capture cannot proceed because the compositor does not expose a usable
    /// per-window capture route or the selected toplevel is not available.
    Unavailable {
        reason: crate::Failure,
    },
}
