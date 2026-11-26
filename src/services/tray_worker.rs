//! Tray worker.
//!
//! The worker owns the StatusNotifierWatcher registration. It scans the bus
//! for tray items and runs tray activations. Both happen on the worker thread,
//! so the UI thread never waits for the bus.

#![allow(dead_code)]

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use crate::services::status_notifier::{NotifierItem, StatusNotifier};

/// How long the worker waits before it scans the bus again.
const SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// Command sent to the tray worker.
#[derive(Clone, Debug)]
pub enum TrayCommand {
    /// Activate the item with this bus name.
    Activate(String),
}

/// Result of one tray worker step.
#[derive(Clone, Debug)]
pub enum TrayResult {
    /// The confirmed tray items after a scan.
    Items(Vec<NotifierItem>),
    /// The item service confirmed the activation.
    Activated(String),
    /// The activation failed.
    ActivateFailed(String, String),
}

/// Tray worker.
pub struct TrayWorker {
    pub cmd_tx: Sender<TrayCommand>,
    pub result_rx: Receiver<TrayResult>,
}

impl TrayWorker {
    /// Spawn the worker. Registration fails when another host owns the bus
    /// name, and the worker reports that state as an empty tray.
    pub fn spawn() -> Option<Self> {
        let notifier = match StatusNotifier::register() {
            Ok(notifier) => notifier,
            Err(error) => {
                eprintln!("rshell: status notifier registration failed: {error}");
                return None;
            }
        };
        let (cmd_tx, cmd_rx) = mpsc::channel::<TrayCommand>();
        let (result_tx, result_rx) = mpsc::channel::<TrayResult>();
        std::thread::spawn(move || {
            loop {
                match cmd_rx.recv_timeout(SCAN_INTERVAL) {
                    Ok(TrayCommand::Activate(bus_name)) => {
                        let result = match notifier.activate(&bus_name) {
                            Ok(()) => TrayResult::Activated(bus_name),
                            Err(message) => TrayResult::ActivateFailed(bus_name, message),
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
        Some(Self { cmd_tx, result_rx })
    }
}
