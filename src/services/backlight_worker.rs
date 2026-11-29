//! Serialized backlight worker.

use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Debug)]
pub enum BacklightCommand {
    Read,
    Adjust(i8),
    ReadOutputs(Vec<String>),
    AdjustOutput { output: String, delta: i8 },
}

#[derive(Debug)]
pub enum BacklightResult {
    Reading(crate::services::backlight::BacklightDevice),
    Adjusted(crate::services::backlight::BacklightDevice),
    Unavailable,
    Error(String),
    Output {
        name: String,
        value: Result<super::display_brightness::Reading, String>,
    },
}

pub struct BacklightWorker {
    pub cmd_tx: Sender<BacklightCommand>,
    pub result_rx: Receiver<BacklightResult>,
}

impl BacklightWorker {
    pub fn spawn() -> Self {
        Self::spawn_with(std::sync::Arc::new(
            crate::services::backlight::SysfsBackend,
        ))
    }

    /// Spawn a worker with an explicit backend. Fixture tests use this.
    pub fn spawn_with(backend: crate::services::backlight::SharedBackend) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<BacklightCommand>();
        let (res_tx, result_rx) = mpsc::channel::<BacklightResult>();
        std::thread::spawn(move || {
            let mut last: Option<crate::services::backlight::BacklightDevice> = None;
            let mut displays = super::display_brightness::DisplayBrightness::from_env();
            loop {
                match cmd_rx.recv_timeout(std::time::Duration::from_secs(1)) {
                    Ok(BacklightCommand::ReadOutputs(outputs)) => {
                        for name in outputs {
                            let value = displays
                                .read(&name, &*backend)
                                .map_err(|error| error.to_string());
                            let _ = res_tx.send(BacklightResult::Output { name, value });
                        }
                    }
                    Ok(BacklightCommand::AdjustOutput {
                        output: name,
                        delta,
                    }) => {
                        let value = displays
                            .adjust(&name, &*backend, delta)
                            .map_err(|error| error.to_string());
                        let _ = res_tx.send(BacklightResult::Output { name, value });
                    }
                    Ok(BacklightCommand::Read) => {
                        let devices = crate::services::backlight::discover_with(&*backend);
                        match devices.first() {
                            Some(device) => {
                                last = Some(device.clone());
                                let _ = res_tx.send(BacklightResult::Reading(device.clone()));
                            }
                            None => {
                                last = None;
                                let _ = res_tx.send(BacklightResult::Unavailable);
                            }
                        }
                    }
                    Ok(BacklightCommand::Adjust(delta)) => {
                        if last.is_none() {
                            let devices = crate::services::backlight::discover_with(&*backend);
                            match devices.first() {
                                Some(device) => last = Some(device.clone()),
                                None => {
                                    let _ = res_tx.send(BacklightResult::Unavailable);
                                    continue;
                                }
                            }
                        }
                        let Some(device) = last.as_ref() else {
                            let _ = res_tx.send(BacklightResult::Unavailable);
                            continue;
                        };
                        let current = device.percentage() as i16;
                        let new_pct = (current + delta as i16).clamp(0, 100) as u8;
                        let level =
                            crate::services::backlight::percentage_to_level(device, new_pct);
                        match backend.write_level(&device.name, level) {
                            Ok(()) => {
                                let devices = crate::services::backlight::discover_with(&*backend);
                                match devices.first() {
                                    Some(updated) => {
                                        last = Some(updated.clone());
                                        let _ =
                                            res_tx.send(BacklightResult::Adjusted(updated.clone()));
                                    }
                                    None => {
                                        last = None;
                                        let _ = res_tx.send(BacklightResult::Unavailable);
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = res_tx.send(BacklightResult::Error(e.to_string()));
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let devices = crate::services::backlight::discover_with(&*backend);
                        match devices.first() {
                            Some(device) => {
                                last = Some(device.clone());
                                let _ = res_tx.send(BacklightResult::Reading(device.clone()));
                            }
                            None => {
                                last = None;
                                let _ = res_tx.send(BacklightResult::Unavailable);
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
    use crate::services::backlight::BacklightBackend;
    use std::sync::Mutex;

    struct FakeBackend {
        state: Mutex<FakeState>,
    }

    struct FakeState {
        devices: Vec<(String, u32, u32)>,
        writes: Vec<(String, u32)>,
        fail_write: bool,
    }

    impl FakeBackend {
        fn new(devices: Vec<(String, u32, u32)>) -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                state: Mutex::new(FakeState {
                    devices,
                    writes: Vec::new(),
                    fail_write: false,
                }),
            })
        }

        fn set_fail_write(&self, fails: bool) {
            self.state.lock().unwrap().fail_write = fails;
        }

        fn set_devices(&self, devices: Vec<(String, u32, u32)>) {
            self.state.lock().unwrap().devices = devices;
        }

        fn writes(&self) -> Vec<(String, u32)> {
            self.state.lock().unwrap().writes.clone()
        }
    }

    impl BacklightBackend for FakeBackend {
        fn devices(&self) -> Vec<(String, u32, u32)> {
            self.state.lock().unwrap().devices.clone()
        }
        fn write_level(&self, device: &str, level: u32) -> crate::Result<()> {
            let mut state = self.state.lock().unwrap();
            if state.fail_write {
                return Err("permission denied".into());
            }
            state.writes.push((device.to_owned(), level));
            if let Some(entry) = state.devices.iter_mut().find(|(name, _, _)| name == device) {
                entry.2 = level;
            }
            Ok(())
        }
    }

    fn recv_result(worker: &BacklightWorker) -> BacklightResult {
        worker
            .result_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker result")
    }

    #[test]
    fn read_reports_current_percentage() {
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 400)]);
        let worker = BacklightWorker::spawn_with(backend);
        worker.cmd_tx.send(BacklightCommand::Read).unwrap();
        match recv_result(&worker) {
            BacklightResult::Reading(device) => assert_eq!(device.percentage(), 40),
            other => panic!("expected reading, got {other:?}"),
        }
    }

    #[test]
    fn no_device_reports_unavailable() {
        let backend = FakeBackend::new(Vec::new());
        let worker = BacklightWorker::spawn_with(backend);
        worker.cmd_tx.send(BacklightCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), BacklightResult::Unavailable));
    }

    #[test]
    fn adjust_writes_level_and_reports_readback() {
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 400)]);
        let worker = BacklightWorker::spawn_with(backend.clone());
        worker.cmd_tx.send(BacklightCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), BacklightResult::Reading(_)));

        worker.cmd_tx.send(BacklightCommand::Adjust(10)).unwrap();
        match recv_result(&worker) {
            BacklightResult::Adjusted(device) => assert_eq!(device.percentage(), 50),
            other => panic!("expected adjusted, got {other:?}"),
        }
        assert_eq!(backend.writes(), vec![("test".to_owned(), 500)]);
    }

    #[test]
    fn failed_write_reports_error() {
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 400)]);
        backend.set_fail_write(true);
        let worker = BacklightWorker::spawn_with(backend);
        worker.cmd_tx.send(BacklightCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), BacklightResult::Reading(_)));

        worker.cmd_tx.send(BacklightCommand::Adjust(10)).unwrap();
        match recv_result(&worker) {
            BacklightResult::Error(message) => assert!(message.contains("permission denied")),
            other => panic!("expected error, got {other:?}"),
        }
    }

    #[test]
    fn adjust_without_reading_discovers_first() {
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 200)]);
        let worker = BacklightWorker::spawn_with(backend.clone());
        worker.cmd_tx.send(BacklightCommand::Adjust(10)).unwrap();
        match recv_result(&worker) {
            BacklightResult::Adjusted(device) => assert_eq!(device.percentage(), 30),
            other => panic!("expected adjusted, got {other:?}"),
        }
    }

    #[test]
    fn device_removal_reports_unavailable() {
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 400)]);
        let worker = BacklightWorker::spawn_with(backend.clone());
        worker.cmd_tx.send(BacklightCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), BacklightResult::Reading(_)));

        backend.set_devices(Vec::new());
        worker.cmd_tx.send(BacklightCommand::Read).unwrap();
        assert!(matches!(recv_result(&worker), BacklightResult::Unavailable));
    }
}
