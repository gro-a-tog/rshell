//! Serialized battery worker.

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
    /// Spawn the worker. Fails when the OS refuses the worker thread.
    pub fn spawn() -> crate::Result<Self> {
        Self::spawn_with(std::sync::Arc::new(crate::services::battery::SysfsBackend))
    }

    /// Spawn a worker with an explicit backend. Fixture tests use this.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    pub fn spawn_with(backend: crate::services::battery::SharedBackend) -> crate::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<BatteryCommand>();
        let (res_tx, result_rx) = mpsc::channel::<BatteryResult>();
        std::thread::Builder::new()
            .name(crate::services::thread_name::BATTERY.into())
            .spawn(move || {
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
            })?;
        Ok(Self { cmd_tx, result_rx })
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

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::battery::{BatteryBackend, BatteryReading};
    use std::sync::{Mutex, PoisonError};

    #[test]
    fn test_services_battery_worker_spawn_with_fixture_change_reaches_result() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(Some(BatteryReading {
            percentage: 55,
            charging: false,
            discharging: true,
        }));
        let worker = BatteryWorker::spawn_with(backend.clone())?;

        // -- Exec & Check
        worker.cmd_tx.send(BatteryCommand::Read)?;
        match recv_result(&worker)? {
            BatteryResult::Reading(r) => assert_eq!(r.percentage, 55),
            other => panic!("expected reading, got {other:?}"),
        }

        backend.set(Some(BatteryReading {
            percentage: 80,
            charging: true,
            discharging: false,
        }));
        worker.cmd_tx.send(BatteryCommand::Read)?;
        match recv_result(&worker)? {
            BatteryResult::Reading(r) => {
                assert_eq!(r.percentage, 80);
                assert!(r.charging);
            }
            other => panic!("expected reading, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_battery_worker_spawn_with_no_battery_reports_unavailable() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(None);
        let worker = BatteryWorker::spawn_with(backend)?;

        // -- Exec
        worker.cmd_tx.send(BatteryCommand::Read)?;

        // -- Check
        assert!(matches!(recv_result(&worker)?, BatteryResult::Unavailable));

        Ok(())
    }

    // -- Test Support

    struct FakeBackend {
        reading: Mutex<Option<BatteryReading>>,
    }

    impl FakeBackend {
        fn new(reading: Option<BatteryReading>) -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                reading: Mutex::new(reading),
            })
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
        fn set(&self, reading: Option<BatteryReading>) {
            *self.reading.lock().unwrap_or_else(PoisonError::into_inner) = reading;
        }
    }

    impl BatteryBackend for FakeBackend {
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
        fn read(&self) -> Option<BatteryReading> {
            self.reading
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn recv_result(worker: &BatteryWorker) -> Result<BatteryResult> {
        Ok(worker
            .result_rx
            .recv_timeout(std::time::Duration::from_secs(5))?)
    }
}

// endregion: --- Tests
