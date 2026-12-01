//! Serialized backlight worker.

use std::sync::mpsc::{self, Receiver, Sender};

use super::display_socket::DisplaySocket;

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
    Error(crate::Error),
    Output {
        name: String,
        value: crate::Result<super::display_brightness::Reading>,
    },
}

pub struct BacklightWorker {
    pub cmd_tx: Sender<BacklightCommand>,
    pub result_rx: Receiver<BacklightResult>,
}

impl BacklightWorker {
    /// Spawn the worker. Software brightness connects to `display`, and is
    /// unavailable without one. Fails when the OS refuses the worker thread.
    pub fn spawn(display: Option<DisplaySocket>) -> crate::Result<Self> {
        Self::spawn_with(
            std::sync::Arc::new(crate::services::backlight::SysfsBackend),
            display,
        )
    }

    /// Spawn a worker with an explicit backend. Fixture tests use this, with
    /// no display.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    pub fn spawn_with(
        backend: crate::services::backlight::SharedBackend,
        display: Option<DisplaySocket>,
    ) -> crate::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<BacklightCommand>();
        let (res_tx, result_rx) = mpsc::channel::<BacklightResult>();
        std::thread::Builder::new()
            .name(crate::services::thread_name::BACKLIGHT.into())
            .spawn(move || {
                let mut last: Option<crate::services::backlight::BacklightDevice> = None;
                let mut displays = super::display_brightness::DisplayBrightness::new(display);
                loop {
                    match cmd_rx.recv_timeout(std::time::Duration::from_secs(1)) {
                        Ok(BacklightCommand::ReadOutputs(outputs)) => {
                            for name in outputs {
                                let value = displays.read(&name, &*backend);
                                let _ = res_tx.send(BacklightResult::Output { name, value });
                            }
                        }
                        Ok(BacklightCommand::AdjustOutput {
                            output: name,
                            delta,
                        }) => {
                            let value = displays.adjust(&name, &*backend, delta);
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
                                    let devices =
                                        crate::services::backlight::discover_with(&*backend);
                                    match devices.first() {
                                        Some(updated) => {
                                            last = Some(updated.clone());
                                            let _ = res_tx
                                                .send(BacklightResult::Adjusted(updated.clone()));
                                        }
                                        None => {
                                            last = None;
                                            let _ = res_tx.send(BacklightResult::Unavailable);
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = res_tx.send(BacklightResult::Error(e));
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
            })?;
        Ok(Self { cmd_tx, result_rx })
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::backlight::BacklightBackend;
    use std::sync::{Mutex, PoisonError};

    #[test]
    fn test_services_backlight_worker_spawn_with_read_reports_current_percentage() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 400)]);
        let worker = BacklightWorker::spawn_with(backend, None)?;

        // -- Exec
        worker.cmd_tx.send(BacklightCommand::Read)?;

        // -- Check
        match recv_result(&worker)? {
            BacklightResult::Reading(device) => assert_eq!(device.percentage(), 40),
            other => panic!("expected reading, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_backlight_worker_spawn_with_no_device_reports_unavailable() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(Vec::new());
        let worker = BacklightWorker::spawn_with(backend, None)?;

        // -- Exec
        worker.cmd_tx.send(BacklightCommand::Read)?;

        // -- Check
        assert!(matches!(
            recv_result(&worker)?,
            BacklightResult::Unavailable
        ));

        Ok(())
    }

    #[test]
    fn test_services_backlight_worker_spawn_with_adjust_writes_level_and_reports_readback()
    -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 400)]);
        let worker = BacklightWorker::spawn_with(backend.clone(), None)?;
        worker.cmd_tx.send(BacklightCommand::Read)?;
        assert!(matches!(recv_result(&worker)?, BacklightResult::Reading(_)));

        // -- Exec
        worker.cmd_tx.send(BacklightCommand::Adjust(10))?;

        // -- Check
        match recv_result(&worker)? {
            BacklightResult::Adjusted(device) => assert_eq!(device.percentage(), 50),
            other => panic!("expected adjusted, got {other:?}"),
        }
        assert_eq!(backend.writes(), vec![("test".to_owned(), 500)]);

        Ok(())
    }

    #[test]
    fn test_services_backlight_worker_spawn_with_failed_write_reports_error() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 400)]);
        backend.set_fail_write(true);
        let worker = BacklightWorker::spawn_with(backend, None)?;
        worker.cmd_tx.send(BacklightCommand::Read)?;
        assert!(matches!(recv_result(&worker)?, BacklightResult::Reading(_)));

        // -- Exec
        worker.cmd_tx.send(BacklightCommand::Adjust(10))?;

        // -- Check
        match recv_result(&worker)? {
            BacklightResult::Error(error) => {
                assert!(error.to_string().contains("permission denied"));
            }
            other => panic!("expected error, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_backlight_worker_spawn_with_adjust_without_reading_discovers_first()
    -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 200)]);
        let worker = BacklightWorker::spawn_with(backend.clone(), None)?;

        // -- Exec
        worker.cmd_tx.send(BacklightCommand::Adjust(10))?;

        // -- Check
        match recv_result(&worker)? {
            BacklightResult::Adjusted(device) => assert_eq!(device.percentage(), 30),
            other => panic!("expected adjusted, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_backlight_worker_spawn_with_device_removal_reports_unavailable() -> Result<()>
    {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(vec![("test".to_owned(), 1000, 400)]);
        let worker = BacklightWorker::spawn_with(backend.clone(), None)?;
        worker.cmd_tx.send(BacklightCommand::Read)?;
        assert!(matches!(recv_result(&worker)?, BacklightResult::Reading(_)));

        // -- Exec
        backend.set_devices(Vec::new());
        worker.cmd_tx.send(BacklightCommand::Read)?;

        // -- Check
        assert!(matches!(
            recv_result(&worker)?,
            BacklightResult::Unavailable
        ));

        Ok(())
    }

    // -- Test Support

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
            self.state().fail_write = fails;
        }

        fn set_devices(&self, devices: Vec<(String, u32, u32)>) {
            self.state().devices = devices;
        }

        fn writes(&self) -> Vec<(String, u32)> {
            self.state().writes.clone()
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
        fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl BacklightBackend for FakeBackend {
        fn devices(&self) -> Vec<(String, u32, u32)> {
            self.state().devices.clone()
        }
        fn write_level(&self, device: &str, level: u32) -> crate::Result<()> {
            let mut state = self.state();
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

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn recv_result(worker: &BacklightWorker) -> Result<BacklightResult> {
        Ok(worker
            .result_rx
            .recv_timeout(std::time::Duration::from_secs(5))?)
    }
}

// endregion: --- Tests
