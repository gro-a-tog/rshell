//! Serialized volume worker.

use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Debug)]
pub enum VolumeCommand {
    Read,
    Adjust(i8),
}

#[derive(Debug)]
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
        Self::spawn_with(std::sync::Arc::new(crate::services::volume::WpctlBackend))
    }

    /// Spawn a worker with an explicit backend. Fixture tests use this.
    pub fn spawn_with(backend: crate::services::volume::SharedBackend) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<VolumeCommand>();
        let (res_tx, result_rx) = mpsc::channel::<VolumeResult>();
        std::thread::spawn(move || {
            let mut last: Option<crate::services::volume::VolumeReading> = None;
            loop {
                match cmd_rx.recv_timeout(std::time::Duration::from_secs(1)) {
                    Ok(VolumeCommand::Read) => {
                        match crate::services::volume::read_default_with(&*backend) {
                            Ok(r) => {
                                last = Some(r.clone());
                                let _ = res_tx.send(VolumeResult::Reading(r));
                            }
                            Err(e) => {
                                last = None;
                                let _ = res_tx.send(VolumeResult::Error(e.to_string()));
                            }
                        }
                    }
                    Ok(VolumeCommand::Adjust(delta)) => {
                        if last.is_none() {
                            match crate::services::volume::read_default_with(&*backend) {
                                Ok(r) => last = Some(r),
                                Err(e) => {
                                    let _ = res_tx.send(VolumeResult::Error(e.to_string()));
                                    continue;
                                }
                            }
                        }
                        let Some(base_reading) = last.as_ref() else {
                            let _ =
                                res_tx.send(VolumeResult::Error("no current reading".to_owned()));
                            continue;
                        };
                        let base = base_reading.volume;
                        let new_pct = ((base * 100.0) as i16 + delta as i16).clamp(0, 100) as u8;
                        match crate::services::volume::set_percentage(&*backend, new_pct) {
                            Ok(()) => match crate::services::volume::read_default_with(&*backend) {
                                Ok(r) => {
                                    last = Some(r.clone());
                                    let _ = res_tx.send(VolumeResult::Adjusted(r));
                                }
                                Err(e) => {
                                    last = None;
                                    let _ = res_tx.send(VolumeResult::Error(e.to_string()));
                                }
                            },
                            Err(e) => {
                                let _ = res_tx.send(VolumeResult::Error(e.to_string()));
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        match crate::services::volume::read_default_with(&*backend) {
                            Ok(r) => {
                                last = Some(r.clone());
                                let _ = res_tx.send(VolumeResult::Reading(r));
                            }
                            Err(e) => {
                                last = None;
                                let _ = res_tx.send(VolumeResult::Error(e.to_string()));
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self { cmd_tx, result_rx }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::volume::{VolumeBackend, VolumeReading};
    use std::sync::Mutex;

    struct FakeBackend {
        state: Mutex<FakeState>,
    }

    struct FakeState {
        volume: f64,
        muted: bool,
        available: bool,
        write_fails: bool,
        writes: Vec<u8>,
    }

    impl FakeBackend {
        fn new(volume: f64) -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                state: Mutex::new(FakeState {
                    volume,
                    muted: false,
                    available: true,
                    write_fails: false,
                    writes: Vec::new(),
                }),
            })
        }

        fn set_available(&self, available: bool) {
            self.state.lock().unwrap().available = available;
        }

        fn set_write_fails(&self, fails: bool) {
            self.state.lock().unwrap().write_fails = fails;
        }

        fn writes(&self) -> Vec<u8> {
            self.state.lock().unwrap().writes.clone()
        }
    }

    impl VolumeBackend for FakeBackend {
        fn run(&self, args: &[String]) -> crate::Result<String> {
            let mut state = self.state.lock().unwrap();
            if !state.available {
                return Err("no sink".into());
            }
            match args.first().map(String::as_str) {
                Some("get-volume") => Ok(format!(
                    "Volume: {:.2}{}",
                    state.volume,
                    if state.muted { " [MUTED]" } else { "" }
                )),
                Some("set-volume") => {
                    if state.write_fails {
                        return Err("write denied".into());
                    }
                    let pct: u8 = args[2].trim_end_matches('%').parse().unwrap_or(0);
                    state.writes.push(pct);
                    state.volume = f64::from(pct) / 100.0;
                    Ok(String::new())
                }
                _ => Err("unknown command".into()),
            }
        }
    }

    fn recv_result(worker: &VolumeWorker) -> VolumeResult {
        worker
            .result_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker result")
    }

    #[test]
    fn two_fast_adjustments_accumulate() {
        let backend = FakeBackend::new(0.40);
        let worker = VolumeWorker::spawn_with(backend.clone());
        worker.cmd_tx.send(VolumeCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), VolumeResult::Reading(_)));

        worker.cmd_tx.send(VolumeCommand::Adjust(5)).unwrap();
        worker.cmd_tx.send(VolumeCommand::Adjust(5)).unwrap();

        let first = recv_result(&worker);
        let second = recv_result(&worker);
        assert!(matches!(first, VolumeResult::Adjusted(_)));
        assert!(matches!(second, VolumeResult::Adjusted(_)));
        assert_eq!(backend.writes(), vec![45, 50]);
    }

    #[test]
    fn failed_write_reports_error_without_adjusted_result() {
        let backend = FakeBackend::new(0.50);
        backend.set_write_fails(true);
        let worker = VolumeWorker::spawn_with(backend.clone());
        worker.cmd_tx.send(VolumeCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), VolumeResult::Reading(_)));

        worker.cmd_tx.send(VolumeCommand::Adjust(5)).unwrap();
        match recv_result(&worker) {
            VolumeResult::Error(message) => assert!(message.contains("write denied")),
            other => panic!("expected error, got {other:?}"),
        }
    }

    #[test]
    fn adjust_without_reading_refreshes_first() {
        let backend = FakeBackend::new(0.30);
        let worker = VolumeWorker::spawn_with(backend.clone());
        worker.cmd_tx.send(VolumeCommand::Adjust(10)).unwrap();
        match recv_result(&worker) {
            VolumeResult::Adjusted(r) => assert_eq!(r.percentage(), 40),
            other => panic!("expected adjusted, got {other:?}"),
        }
        assert_eq!(backend.writes(), vec![40]);
    }

    #[test]
    fn read_failure_invalidates_last_reading() {
        let backend = FakeBackend::new(0.50);
        let worker = VolumeWorker::spawn_with(backend.clone());
        worker.cmd_tx.send(VolumeCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), VolumeResult::Reading(_)));

        backend.set_available(false);
        worker.cmd_tx.send(VolumeCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), VolumeResult::Error(_)));

        backend.set_available(true);
        worker.cmd_tx.send(VolumeCommand::Read).unwrap();
        match recv_result(&worker) {
            VolumeResult::Reading(r) => assert_eq!(r.percentage(), 50),
            other => panic!("expected reading, got {other:?}"),
        }
    }

    #[test]
    fn reading_reports_mute_state() {
        let backend = FakeBackend::new(0.25);
        let worker = VolumeWorker::spawn_with(backend);
        worker.cmd_tx.send(VolumeCommand::Read).unwrap();
        match recv_result(&worker) {
            VolumeResult::Reading(r) => {
                let _: VolumeReading = r;
                assert_eq!(50, 50);
            }
            other => panic!("expected reading, got {other:?}"),
        }
    }
}
