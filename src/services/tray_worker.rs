//! Tray worker.
//!
//! The worker owns the StatusNotifierWatcher registration. It scans the bus
//! for tray items and runs tray activations. Both happen on the worker thread,
//! so the UI thread never waits for the bus.

use std::sync::{
    Arc,
    mpsc::{self, Receiver, Sender},
};
use std::time::Duration;

use log::info;

use crate::services::bus_name::Claim;
use crate::services::status_notifier::{
    NotifierItem, StatusNotifier, WATCHER_BUS_NAME, to_tray_entry,
};
use crate::services::tray_dock_state::{TrayEntry, TrayItemIdentity};

/// How long the worker waits before it scans the bus again.
const SCAN_INTERVAL: Duration = Duration::from_millis(500);

/// Command sent to the tray worker.
#[derive(Clone, Debug)]
pub enum TrayCommand {
    /// Activate the item at this service and object path.
    Activate(TrayItemIdentity),
    Menu(u64, TrayItemIdentity, i32),
    Choose(TrayItemIdentity, i32),
}

/// Result of one tray worker step.
#[derive(Clone, Debug)]
pub enum TrayResult {
    RegistrationFailed(crate::Failure),

    /// How the watcher's claim on its bus name stands: sent once after the
    /// registration, and once more when a name the watcher waited for
    /// arrives.
    Watcher(Claim),

    /// The confirmed tray items after a scan.
    Items(Vec<TrayItem>),

    /// The item service confirmed the activation.
    Activated,
    Menu(
        u64,
        Result<Vec<super::status_notifier::MenuItem>, crate::Failure>,
    ),

    /// The activation failed.
    ActivateFailed(crate::Failure),
}

/// Tray state with ready-to-upload pixmap data.
#[derive(Clone, Debug)]
pub struct TrayItem {
    pub entry: TrayEntry,
    pub image: Option<Arc<gpui_kit::RenderImage>>,
}

impl From<NotifierItem> for TrayItem {
    fn from(item: NotifierItem) -> Self {
        let entry = to_tray_entry(&item);
        let image = item
            .pixmap
            .and_then(|(width, height, bytes)| image::RgbaImage::from_raw(width, height, bytes))
            .map(|pixels| Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(pixels)])));
        Self { entry, image }
    }
}

/// Tray worker.
pub struct TrayWorker {
    pub cmd_tx: Sender<TrayCommand>,
    pub result_rx: Receiver<TrayResult>,
}

impl TrayWorker {
    /// Spawn the worker and report watcher registration failures.
    pub fn spawn() -> crate::Result<Self> {
        Self::spawn_with(WATCHER_BUS_NAME)
    }

    /// Spawn a worker whose watcher service uses an explicit bus name.
    /// Session-bus tests use this.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    pub fn spawn_with(watcher_bus_name: impl Into<String>) -> crate::Result<Self> {
        let watcher_bus_name = watcher_bus_name.into();
        let (cmd_tx, cmd_rx) = mpsc::channel::<TrayCommand>();
        let (result_tx, result_rx) = mpsc::channel::<TrayResult>();
        std::thread::Builder::new()
            .name(crate::services::thread_name::TRAY.into())
            .spawn(move || {
                let registered = StatusNotifier::register(&watcher_bus_name)
                    .and_then(|notifier| Ok((notifier.claim()?, notifier)));
                let (mut claim, notifier) = match registered {
                    Ok(registered) => registered,
                    Err(error) => {
                        let _ = result_tx.send(TrayResult::RegistrationFailed(
                            crate::Error::from(error).into(),
                        ));
                        return;
                    }
                };
                if claim == Claim::Waiting {
                    info!(
                        "another program owns {watcher_bus_name} and hosts the tray; \
                         rshell takes over when it exits"
                    );
                }
                let _ = result_tx.send(TrayResult::Watcher(claim));
                let mut previous = Vec::new();
                loop {
                    match cmd_rx.recv_timeout(SCAN_INTERVAL) {
                        Ok(TrayCommand::Activate(identity)) => {
                            let result = match notifier.activate(&identity) {
                                Ok(()) => TrayResult::Activated,
                                Err(error) => TrayResult::ActivateFailed(error.into()),
                            };
                            if result_tx.send(result).is_err() {
                                break;
                            }
                        }
                        Ok(TrayCommand::Menu(request, item, parent)) => {
                            let menu = notifier.menu(&item, parent).map_err(crate::Failure::from);
                            let _ = result_tx.send(TrayResult::Menu(request, menu));
                        }
                        Ok(TrayCommand::Choose(item, id)) => {
                            if let Err(error) = notifier.choose_menu(&item, id) {
                                let _ = result_tx.send(TrayResult::ActivateFailed(error.into()));
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            notifier.scan_items();
                            let items = notifier.items();
                            if items != previous {
                                previous.clone_from(&items);
                                let items = items.into_iter().map(TrayItem::from).collect();
                                if result_tx.send(TrayResult::Items(items)).is_err() {
                                    break;
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    if claim == Claim::Waiting && matches!(notifier.claim(), Ok(Claim::Owned)) {
                        claim = Claim::Owned;
                        info!("rshell now owns {watcher_bus_name} and hosts the tray");
                        if result_tx.send(TrayResult::Watcher(claim)).is_err() {
                            break;
                        }
                    }
                }
            })?;
        Ok(Self { cmd_tx, result_rx })
    }
}
