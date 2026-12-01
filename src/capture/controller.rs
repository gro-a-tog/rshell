use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, channel, sync_channel},
    },
    thread::JoinHandle,
};

use super::{CaptureStatus, CapturedFrame, hyprland};
use crate::Result;
use crate::services::display_socket::DisplaySocket;

pub(crate) const FRAME_QUEUE_CAPACITY: usize = 1;

/// Options for the isolated capture test.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CaptureOptions {
    /// Select a toplevel by its exact Wayland app ID.
    pub target_app_id: Option<String>,

    /// Require a compositor-issued mapping to this window address.
    pub target_address: Option<u64>,
}

/// Controls the lifetime of the capture worker.
pub struct CaptureController {
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) visible: Arc<AtomicBool>,
    pub(crate) worker: Option<JoinHandle<()>>,
}

impl CaptureController {
    /// Start the capture worker, which opens a connection of its own to
    /// `display`, the shell's display. Without one the worker reports that
    /// it found no compositor.
    pub(crate) fn start(
        options: CaptureOptions,
        display: Option<DisplaySocket>,
    ) -> Result<(Self, Receiver<CapturedFrame>, Receiver<CaptureStatus>)> {
        let (frame_sender, frame_receiver) = sync_channel(FRAME_QUEUE_CAPACITY);
        let (status_sender, status_receiver) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let visible = Arc::new(AtomicBool::new(true));

        let worker_stop = Arc::clone(&stop);
        let worker_visible = Arc::clone(&visible);
        let worker = std::thread::Builder::new()
            .name(crate::services::thread_name::CAPTURE.to_owned())
            .spawn(move || {
                if let Err(error) = hyprland::run(
                    options,
                    display.as_ref(),
                    frame_sender,
                    status_sender.clone(),
                    worker_visible,
                    worker_stop,
                ) {
                    let _ = status_sender.send(CaptureStatus::Error(error.into()));
                }
            })
            .map_err(|error| format!("failed to start the capture worker: {error}"))?;

        Ok((
            Self {
                stop,
                visible,
                worker: Some(worker),
            },
            frame_receiver,
            status_receiver,
        ))
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    pub(super) fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take()
            && worker.is_finished()
        {
            let _ = worker.join();
        }

        // A running worker can block inside Wayland registry setup. Do not join
        // it on the UI thread. Dropping the handle detaches the worker, which
        // checks the stop flag after startup and releases its capture.
    }
}

impl Drop for CaptureController {
    fn drop(&mut self) {
        self.stop();
    }
}
