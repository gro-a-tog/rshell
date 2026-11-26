//! Serialized battery worker.
//!
#![allow(dead_code)]

use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Debug)]
pub enum BatteryCommand {
    Read,
}

#[derive(Debug)]
pub enum BatteryResult {
    Reading(crate::services::battery::BatteryReading),
    Unavailable,
}

pub struct BatteryWorker {
    pub cmd_tx: Sender<BatteryCommand>,
    pub result_rx: Receiver<BatteryResult>,
}

impl BatteryWorker {
    pub fn spawn() -> Self {
        Self::spawn_with(std::sync::Arc::new(crate::services::battery::SysfsBackend))
    }

    /// Spawn a worker with an explicit backend. Fixture tests use this.
    pub fn spawn_with(backend: crate::services::battery::SharedBackend) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<BatteryCommand>();
        let (res_tx, result_rx) = mpsc::channel::<BatteryResult>();
        std::thread::spawn(move || {
            loop {
                match cmd_rx.recv_timeout(std::time::Duration::from_secs(2)) {
                    Ok(BatteryCommand::Read) => {
                        publish(&backend, &res_tx);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        publish(&backend, &res_tx);
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self { cmd_tx, result_rx }
    }
}

fn publish(backend: &crate::services::battery::SharedBackend, res_tx: &Sender<BatteryResult>) {
    match crate::services::battery::read_with(&**backend) {
        Some(reading) => {
            let _ = res_tx.send(BatteryResult::Reading(reading));
        }
        None => {
            let _ = res_tx.send(BatteryResult::Unavailable);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::battery::{BatteryBackend, BatteryReading};
    use std::sync::Mutex;

    struct FakeBackend {
        reading: Mutex<Option<BatteryReading>>,
    }

    impl FakeBackend {
        fn new(reading: Option<BatteryReading>) -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                reading: Mutex::new(reading),
            })
        }

        fn set(&self, reading: Option<BatteryReading>) {
            *self.reading.lock().unwrap() = reading;
        }
    }

    impl BatteryBackend for FakeBackend {
        fn read(&self) -> Option<BatteryReading> {
            self.reading.lock().unwrap().clone()
        }
    }

    fn recv_result(worker: &BatteryWorker) -> BatteryResult {
        worker
            .result_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker result")
    }

    #[test]
    fn fixture_change_reaches_worker_result() {
        let backend = FakeBackend::new(Some(BatteryReading {
            device: "BAT0".to_owned(),
            percentage: 55,
            charging: false,
            discharging: true,
            time_remaining: None,
        }));
        let worker = BatteryWorker::spawn_with(backend.clone());
        worker.cmd_tx.send(BatteryCommand::Read).unwrap();
        match recv_result(&worker) {
            BatteryResult::Reading(r) => assert_eq!(r.percentage, 55),
            other => panic!("expected reading, got {other:?}"),
        }

        backend.set(Some(BatteryReading {
            device: "BAT0".to_owned(),
            percentage: 80,
            charging: true,
            discharging: false,
            time_remaining: None,
        }));
        worker.cmd_tx.send(BatteryCommand::Read).unwrap();
        match recv_result(&worker) {
            BatteryResult::Reading(r) => {
                assert_eq!(r.percentage, 80);
                assert!(r.charging);
            }
            other => panic!("expected reading, got {other:?}"),
        }
    }

    #[test]
    fn no_battery_reports_unavailable() {
        let backend = FakeBackend::new(None);
        let worker = BatteryWorker::spawn_with(backend);
        worker.cmd_tx.send(BatteryCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), BatteryResult::Unavailable));
    }
}
