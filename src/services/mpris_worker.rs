//! Serialized MPRIS worker.

use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Debug)]
pub enum MediaCommand {
    Refresh,
    PlayPause(String),
}

#[derive(Debug)]
pub enum MediaResult {
    Players(Vec<crate::services::mpris::MediaInfo>),
    ActionConfirmed,
    ActionFailed(crate::Error),
}

pub struct MediaWorker {
    pub cmd_tx: Sender<MediaCommand>,
    pub result_rx: Receiver<MediaResult>,
}

impl MediaWorker {
    /// Spawn the worker. Fails when the OS refuses the worker thread.
    pub fn spawn() -> crate::Result<Self> {
        Self::spawn_with(std::sync::Arc::new(crate::services::mpris::DbusBackend))
    }

    /// Spawn a worker with an explicit backend. Fixture tests use this.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    pub fn spawn_with(backend: crate::services::mpris::SharedBackend) -> crate::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<MediaCommand>();
        let (res_tx, result_rx) = mpsc::channel::<MediaResult>();
        std::thread::Builder::new()
            .name(crate::services::thread_name::MEDIA.into())
            .spawn(move || {
                loop {
                    match cmd_rx.recv_timeout(std::time::Duration::from_secs(2)) {
                        Ok(MediaCommand::Refresh) => {
                            let mut infos = Vec::new();
                            for player in crate::services::mpris::players(&*backend) {
                                if let Some(info) = crate::services::mpris::read(&*backend, &player)
                                {
                                    infos.push(info);
                                }
                            }
                            let _ = res_tx.send(MediaResult::Players(infos));
                        }
                        Ok(MediaCommand::PlayPause(player)) => {
                            match crate::services::mpris::play_pause(&*backend, &player) {
                                Ok(()) => {
                                    let _ = res_tx.send(MediaResult::ActionConfirmed);
                                }
                                Err(error) => {
                                    let _ = res_tx.send(MediaResult::ActionFailed(error));
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            let mut infos = Vec::new();
                            for player in crate::services::mpris::players(&*backend) {
                                if let Some(info) = crate::services::mpris::read(&*backend, &player)
                                {
                                    infos.push(info);
                                }
                            }
                            let _ = res_tx.send(MediaResult::Players(infos));
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })?;
        Ok(Self { cmd_tx, result_rx })
    }
}
