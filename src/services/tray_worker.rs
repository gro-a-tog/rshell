//! Tray worker: registers the StatusNotifierWatcher and publishes items.
//!
#![allow(dead_code)]

use std::sync::mpsc::{self, Receiver};

pub struct TrayWorker {
    pub result_rx: Receiver<Vec<crate::services::status_notifier::NotifierItem>>,
}

impl TrayWorker {
    pub fn spawn() -> Option<Self> {
        let notifier = match crate::services::status_notifier::StatusNotifier::register() {
            Ok(notifier) => notifier,
            Err(error) => {
                eprintln!("rshell: status notifier registration failed: {error}");
                return None;
            }
        };
        let (tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                notifier.scan_items();
                let items = notifier.items();
                if tx.send(items).is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        });
        Some(Self { result_rx })
    }
}
