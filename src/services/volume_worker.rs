//! Serialized volume worker.
//!
#![allow(dead_code)]

use std::sync::mpsc::{self, Receiver, Sender};

pub enum VolumeCommand {
    Read,
    Adjust(i8),
}

pub enum VolumeResult {
    Reading(crate::services::volume::VolumeReading),
    Adjusted(crate::services::volume::VolumeReading),
    Error(String),
}

pub struct VolumeWorker {
    pub cmd_tx: Sender<VolumeCommand>,
    pub result_rx: Receiver<VolumeResult>,
}

impl VolumeWorker {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<VolumeCommand>();
        let (res_tx, result_rx) = mpsc::channel::<VolumeResult>();
        std::thread::spawn(move || {
            let mut last: Option<crate::services::volume::VolumeReading> = None;
            loop {
                match cmd_rx.recv_timeout(std::time::Duration::from_secs(1)) {
                    Ok(VolumeCommand::Read) => match crate::services::volume::read_default() {
                        Ok(r) => {
                            last = Some(r.clone());
                            let _ = res_tx.send(VolumeResult::Reading(r));
                        }
                        Err(e) => {
                            let _ = res_tx.send(VolumeResult::Error(e));
                        }
                    },
                    Ok(VolumeCommand::Adjust(delta)) => {
                        let Some(base_reading) = last.as_ref() else {
                            let _ =
                                res_tx.send(VolumeResult::Error("no current reading".to_owned()));
                            continue;
                        };
                        let base = base_reading.volume;
                        let new_pct = ((base * 100.0) as i16 + delta as i16).clamp(0, 100) as u8;
                        let result = std::process::Command::new("wpctl")
                            .args([
                                "set-volume",
                                "@DEFAULT_AUDIO_SINK@",
                                &format!("{}%", new_pct),
                            ])
                            .status();
                        match result {
                            Ok(s) if s.success() => match crate::services::volume::read_default() {
                                Ok(r) => {
                                    last = Some(r.clone());
                                    let _ = res_tx.send(VolumeResult::Adjusted(r));
                                }
                                Err(e) => {
                                    let _ = res_tx.send(VolumeResult::Error(e));
                                }
                            },
                            Ok(_) => {
                                let _ =
                                    res_tx.send(VolumeResult::Error("adjust failed".to_owned()));
                            }
                            Err(e) => {
                                let _ = res_tx.send(VolumeResult::Error(e.to_string()));
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if let Ok(r) = crate::services::volume::read_default() {
                            last = Some(r.clone());
                            let _ = res_tx.send(VolumeResult::Reading(r));
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self { cmd_tx, result_rx }
    }
}
