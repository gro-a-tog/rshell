//! Tray worker.
//!
//! The worker owns the StatusNotifierWatcher registration. It scans the bus
//! for tray items and runs tray activations. Both happen on the worker thread,
//! so the UI thread never waits for the bus.

#![allow(dead_code)]

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use crate::services::status_notifier::{NotifierItem, StatusNotifier};
use crate::services::tray_dock_state::TrayItemIdentity;

/// How long the worker waits before it scans the bus again.
const SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// Command sent to the tray worker.
#[derive(Clone, Debug)]
pub enum TrayCommand {
    /// Activate the item at this service and object path.
    Activate(TrayItemIdentity),
}

/// Result of one tray worker step.
#[derive(Clone, Debug)]
pub enum TrayResult {
    /// The watcher registration result.
    Registered { owns_service: bool },
    /// The confirmed tray items after a scan.
    Items(Vec<NotifierItem>),
    /// The item service confirmed the activation.
    Activated(TrayItemIdentity),
    /// The activation failed.
    ActivateFailed(TrayItemIdentity, String),
}

/// Tray worker.
pub struct TrayWorker {
    pub cmd_tx: Sender<TrayCommand>,
    pub result_rx: Receiver<TrayResult>,
}

impl TrayWorker {
    /// Spawn the worker and report watcher registration failures.
    pub fn spawn() -> Result<Self, String> {
        let notifier = StatusNotifier::register().map_err(|error| error.to_string())?;
        let (cmd_tx, cmd_rx) = mpsc::channel::<TrayCommand>();
        let (result_tx, result_rx) = mpsc::channel::<TrayResult>();
        std::thread::spawn(move || {
            let _ = result_tx.send(TrayResult::Registered {
                owns_service: notifier.owns_service(),
            });
            loop {
                match cmd_rx.recv_timeout(SCAN_INTERVAL) {
                    Ok(TrayCommand::Activate(identity)) => {
                        let result = match notifier.activate(&identity) {
                            Ok(()) => TrayResult::Activated(identity),
                            Err(message) => TrayResult::ActivateFailed(identity, message),
                        };
                        if result_tx.send(result).is_err() {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        notifier.scan_items();
                        if result_tx.send(TrayResult::Items(notifier.items())).is_err() {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Ok(Self { cmd_tx, result_rx })
    }
}
