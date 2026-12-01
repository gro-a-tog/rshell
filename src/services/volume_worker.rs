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

    /// Reading the default sink failed, so volume is unavailable.
    Unavailable(crate::Error),

    /// Setting the volume the user asked for failed.
    AdjustFailed(crate::Error),
}

pub struct VolumeWorker {
    pub cmd_tx: Sender<VolumeCommand>,
    pub result_rx: Receiver<VolumeResult>,
}

impl VolumeWorker {
    pub fn spawn() -> crate::Result<Self> {
        Self::spawn_with(std::sync::Arc::new(crate::services::volume::WpctlBackend))
    }

    /// Spawn a worker with an explicit backend. Fixture tests use this.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
    pub fn spawn_with(backend: crate::services::volume::SharedBackend) -> crate::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<VolumeCommand>();
        let (res_tx, result_rx) = mpsc::channel::<VolumeResult>();
        std::thread::Builder::new()
            .name(crate::services::thread_name::VOLUME.into())
            .spawn(move || {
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
                                    let _ = res_tx.send(VolumeResult::Unavailable(e));
                                }
                            }
                        }
                        Ok(VolumeCommand::Adjust(delta)) => {
                            if last.is_none() {
                                match crate::services::volume::read_default_with(&*backend) {
                                    Ok(r) => last = Some(r),
                                    Err(e) => {
                                        let _ = res_tx.send(VolumeResult::Unavailable(e));
                                        continue;
                                    }
                                }
                            }
                            let Some(base_reading) = last.as_ref() else {
                                let _ = res_tx.send(VolumeResult::Unavailable(
                                    crate::Error::custom("no current reading"),
                                ));
                                continue;
                            };
                            let base = base_reading.volume;
                            let new_pct =
                                ((base * 100.0) as i16 + delta as i16).clamp(0, 100) as u8;
                            match crate::services::volume::set_percentage(&*backend, new_pct) {
                                Ok(()) => {
                                    match crate::services::volume::read_default_with(&*backend) {
                                        Ok(r) => {
                                            last = Some(r.clone());
                                            let _ = res_tx.send(VolumeResult::Adjusted(r));
                                        }
                                        Err(e) => {
                                            last = None;
                                            let _ = res_tx.send(VolumeResult::Unavailable(e));
                                        }
                                    }
                                }
                                Err(e) => {
                                    let _ = res_tx.send(VolumeResult::AdjustFailed(e));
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
                                    let _ = res_tx.send(VolumeResult::Unavailable(e));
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
    use crate::services::volume::{VolumeBackend, VolumeReading};
    use std::sync::{Mutex, PoisonError};

    #[test]
    fn test_services_volume_worker_spawn_with_two_fast_adjustments_accumulate() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(0.40);
        let worker = VolumeWorker::spawn_with(backend.clone())?;
        worker.cmd_tx.send(VolumeCommand::Read)?;
        assert!(matches!(recv_result(&worker)?, VolumeResult::Reading(_)));

        // -- Exec
        worker.cmd_tx.send(VolumeCommand::Adjust(5))?;
        worker.cmd_tx.send(VolumeCommand::Adjust(5))?;

        // -- Check
        let first = recv_result(&worker)?;
        let second = recv_result(&worker)?;
        assert!(matches!(first, VolumeResult::Adjusted(_)));
        assert!(matches!(second, VolumeResult::Adjusted(_)));
        assert_eq!(backend.writes(), vec![45, 50]);

        Ok(())
    }

    #[test]
    fn test_services_volume_worker_spawn_with_failed_write_reports_error_without_adjusted()
    -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(0.50);
        backend.set_write_fails(true);
        let worker = VolumeWorker::spawn_with(backend.clone())?;
        worker.cmd_tx.send(VolumeCommand::Read)?;
        assert!(matches!(recv_result(&worker)?, VolumeResult::Reading(_)));

        // -- Exec
        worker.cmd_tx.send(VolumeCommand::Adjust(5))?;

        // -- Check
        match recv_result(&worker)? {
            VolumeResult::AdjustFailed(error) => {
                assert!(error.to_string().contains("write denied"))
            }
            other => panic!("expected error, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_volume_worker_spawn_with_adjust_without_reading_refreshes_first() -> Result<()>
    {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(0.30);
        let worker = VolumeWorker::spawn_with(backend.clone())?;

        // -- Exec
        worker.cmd_tx.send(VolumeCommand::Adjust(10))?;

        // -- Check
        match recv_result(&worker)? {
            VolumeResult::Adjusted(r) => assert_eq!(r.percentage(), 40),
            other => panic!("expected adjusted, got {other:?}"),
        }
        assert_eq!(backend.writes(), vec![40]);

        Ok(())
    }

    #[test]
    fn test_services_volume_worker_spawn_with_read_failure_invalidates_last_reading() -> Result<()>
    {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(0.50);
        let worker = VolumeWorker::spawn_with(backend.clone())?;
        worker.cmd_tx.send(VolumeCommand::Read)?;
        assert!(matches!(recv_result(&worker)?, VolumeResult::Reading(_)));

        // -- Exec & Check
        backend.set_available(false);
        worker.cmd_tx.send(VolumeCommand::Read)?;
        assert!(matches!(
            recv_result(&worker)?,
            VolumeResult::Unavailable(_)
        ));

        backend.set_available(true);
        worker.cmd_tx.send(VolumeCommand::Read)?;
        match recv_result(&worker)? {
            VolumeResult::Reading(r) => assert_eq!(r.percentage(), 50),
            other => panic!("expected reading, got {other:?}"),
        }

        Ok(())
    }

    #[test]
    fn test_services_volume_worker_spawn_with_reading_reports_mute_state() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::new(0.25);
        let worker = VolumeWorker::spawn_with(backend.clone())?;
        let read = || -> Result<VolumeReading> {
            worker.cmd_tx.send(VolumeCommand::Read)?;
            match recv_result(&worker)? {
                VolumeResult::Reading(reading) => Ok(reading),
                other => Err(format!("Should report a reading, not {other:?}").into()),
            }
        };

        // -- Exec
        backend.set_muted(true);
        let muted = read()?;
        backend.set_muted(false);
        let unmuted = read()?;

        // -- Check
        // Muting keeps the volume the sink is set to.
        assert!(muted.muted);
        assert_eq!(muted.percentage(), 25);
        assert!(!unmuted.muted);
        assert_eq!(unmuted.percentage(), 25);

        Ok(())
    }

    // -- Test Support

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

        fn set_muted(&self, muted: bool) {
            self.state().muted = muted;
        }

        fn set_available(&self, available: bool) {
            self.state().available = available;
        }

        fn set_write_fails(&self, fails: bool) {
            self.state().write_fails = fails;
        }

        fn writes(&self) -> Vec<u8> {
            self.state().writes.clone()
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
        fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl VolumeBackend for FakeBackend {
        fn run(&self, args: &[String]) -> crate::Result<String> {
            let mut state = self.state();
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

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 5")]
    fn recv_result(worker: &VolumeWorker) -> Result<VolumeResult> {
        Ok(worker
            .result_rx
            .recv_timeout(std::time::Duration::from_secs(5))?)
    }
}

// endregion: --- Tests
