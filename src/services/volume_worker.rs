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
                match cmd_rx.recv() {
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
                        let base = last.as_ref().map(|r| r.volume).unwrap_or(0.5);
                        let new_pct = ((base * 100.0) as i16 + delta as i16).clamp(0, 100) as u8;
                        let result = std::process::Command::new("wpctl")
                            .args([
                                "set-volume",
                                "@DEFAULT_AUDIO_SINK@",
                                &format!("{}%", new_pct),
                            ])
                            .status();
                        match result {
                            Ok(s) if s.success() => {
                                // Read back
                                match crate::services::volume::read_default() {
                                    Ok(r) => {
                                        last = Some(r.clone());
                                        let _ = res_tx.send(VolumeResult::Adjusted(r));
                                    }
                                    Err(e) => {
                                        let _ = res_tx.send(VolumeResult::Error(e));
                                    }
                                }
                            }
                            Ok(_) => {
                                let _ =
                                    res_tx.send(VolumeResult::Error("adjust failed".to_owned()));
                            }
                            Err(e) => {
                                let _ = res_tx.send(VolumeResult::Error(e.to_string()));
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self { cmd_tx, result_rx }
    }
}
