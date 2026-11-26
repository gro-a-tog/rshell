//! Serialized MPRIS worker.
//!
#![allow(dead_code)]

use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Debug)]
pub enum MediaCommand {
    Refresh,
    Action(String, crate::services::mpris::MediaAction),
}

#[derive(Debug)]
pub enum MediaResult {
    Players(Vec<crate::services::mpris::MediaInfo>),
    ActionConfirmed(String, crate::services::mpris::MediaAction),
    ActionFailed(String, crate::services::mpris::MediaAction, String),
}

pub struct MediaWorker {
    pub cmd_tx: Sender<MediaCommand>,
    pub result_rx: Receiver<MediaResult>,
}

impl MediaWorker {
    pub fn spawn() -> Self {
        Self::spawn_with(std::sync::Arc::new(crate::services::mpris::DbusBackend))
    }

    /// Spawn a worker with an explicit backend. Fixture tests use this.
    pub fn spawn_with(backend: crate::services::mpris::SharedBackend) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<MediaCommand>();
        let (res_tx, result_rx) = mpsc::channel::<MediaResult>();
        std::thread::spawn(move || {
            loop {
                match cmd_rx.recv_timeout(std::time::Duration::from_secs(2)) {
                    Ok(MediaCommand::Refresh) => {
                        let mut infos = Vec::new();
                        for player in crate::services::mpris::players(&*backend) {
                            if let Some(info) = crate::services::mpris::read(&*backend, &player) {
                                infos.push(info);
                            }
                        }
                        let _ = res_tx.send(MediaResult::Players(infos));
                    }
                    Ok(MediaCommand::Action(player, action)) => {
                        match crate::services::mpris::action(&*backend, &player, action) {
                            Ok(()) => {
                                let _ = res_tx.send(MediaResult::ActionConfirmed(player, action));
                            }
                            Err(error) => {
                                let _ =
                                    res_tx.send(MediaResult::ActionFailed(player, action, error));
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let mut infos = Vec::new();
                        for player in crate::services::mpris::players(&*backend) {
                            if let Some(info) = crate::services::mpris::read(&*backend, &player) {
                                infos.push(info);
                            }
                        }
                        let _ = res_tx.send(MediaResult::Players(infos));
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self { cmd_tx, result_rx }
    }
}
