//! Control the current session's Gammastep user unit.

use std::{
    sync::mpsc::{self, RecvTimeoutError, SyncSender},
    time::Duration,
};

use crate::{Error, Failure};

const UNIT: &str = "gammastep.service";
const POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Active,
    Inactive,
    Changing,
    Failed,
    Unavailable,
}

impl State {
    pub fn toggle_target(self) -> Option<bool> {
        match self {
            Self::Active => Some(false),
            Self::Inactive | Self::Failed => Some(true),
            Self::Changing | Self::Unavailable => None,
        }
    }
}

type Reading = Result<State, Failure>;

pub enum Update {
    Status(Reading),
    Completed {
        status: Reading,
        error: Option<Failure>,
    },
}

trait Backend: Send + 'static {
    fn read(&self) -> Reading;
    fn set_enabled(&self, enabled: bool) -> crate::Result<()>;
}

struct Systemctl;

impl Backend for Systemctl {
    fn read(&self) -> Reading {
        parse_status(&systemctl(&[
            "show",
            "--property=LoadState",
            "--property=ActiveState",
        ])?)
    }

    fn set_enabled(&self, enabled: bool) -> crate::Result<()> {
        systemctl(&[if enabled { "start" } else { "stop" }]).map(|_| ())
    }
}

fn systemctl(args: &[&str]) -> crate::Result<String> {
    let args = ["--user", "--no-ask-password"]
        .into_iter()
        .chain(args.iter().copied())
        .chain([UNIT])
        .map(str::to_owned)
        .collect::<Vec<_>>();
    super::volume::run_bounded("systemctl", &args, Duration::from_secs(15))
        .map_err(|error| error.to_string().trim().into())
}

fn parse_status(output: &str) -> Reading {
    let property = |name| {
        output.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key == name).then_some(value)
        })
    };
    match property("LoadState") {
        Some("not-found" | "masked") => return Ok(State::Unavailable),
        Some("loaded") => {}
        Some(load) => return Err(Error::custom(format!("Could not load {UNIT} ({load})")).into()),
        None => return Err(Error::custom(format!("No load state received for {UNIT}")).into()),
    }
    match property("ActiveState") {
        Some("active" | "reloading" | "refreshing") => Ok(State::Active),
        Some("inactive") => Ok(State::Inactive),
        Some("failed") => Ok(State::Failed),
        Some("activating" | "deactivating" | "maintenance") => Ok(State::Changing),
        _ => Err(Error::custom(format!("No recognized active state received for {UNIT}")).into()),
    }
}

fn transition(backend: &impl Backend, enabled: bool) -> (Reading, Option<Failure>) {
    let action = backend.set_enabled(enabled);
    let status = backend.read();
    let expected = if enabled {
        State::Active
    } else {
        State::Inactive
    };
    let error = match action {
        Err(error) => Some(error),
        Ok(()) if status.as_ref() == Ok(&expected) => None,
        Ok(()) => Some(Error::custom(if enabled {
            "Could not confirm that Gammastep started"
        } else {
            "Could not confirm that Gammastep stopped"
        })),
    };
    (status, error.map(Failure::from))
}

pub fn watch() -> crate::Result<(SyncSender<bool>, async_channel::Receiver<Update>)> {
    watch_with(Systemctl, POLL_INTERVAL)
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn watch_with(
    backend: impl Backend,
    interval: Duration,
) -> crate::Result<(SyncSender<bool>, async_channel::Receiver<Update>)> {
    let (actions, commands) = mpsc::sync_channel(1);
    let (updates, receiver) = async_channel::unbounded();
    std::thread::Builder::new()
        .name(crate::services::thread_name::NIGHT_LIGHT.into())
        .spawn(move || {
            let mut previous = backend.read();
            if updates
                .send_blocking(Update::Status(previous.clone()))
                .is_err()
            {
                return;
            }
            loop {
                let update = match commands.recv_timeout(interval) {
                    Ok(enabled) => {
                        let (status, error) = transition(&backend, enabled);
                        previous = status.clone();
                        Update::Completed { status, error }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let status = backend.read();
                        if status == previous {
                            continue;
                        }
                        previous = status.clone();
                        Update::Status(status)
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                if updates.send_blocking(update).is_err() {
                    break;
                }
            }
        })?;
    Ok((actions, receiver))
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::sync::{Arc, Mutex, PoisonError};

    #[test]
    fn test_services_night_light_transition_starts_and_stops_with_confirmed_state() -> Result<()> {
        // -- Setup & Fixtures
        let backend = fake(State::Inactive);

        // -- Exec & Check
        assert_eq!(transition(&backend, true), (Ok(State::Active), None));
        assert_eq!(transition(&backend, false), (Ok(State::Inactive), None));

        Ok(())
    }

    #[test]
    fn test_services_night_light_transition_missing_unit_has_no_toggle_target() -> Result<()> {
        // -- Setup & Fixtures
        let backend = fake(State::Unavailable);
        assert_eq!(backend.read(), Ok(State::Unavailable));
        assert_eq!(State::Unavailable.toggle_target(), None);

        // -- Exec
        let (state, error) = transition(&backend, true);

        // -- Check
        assert_eq!(state, Ok(State::Unavailable));
        assert!(error.is_some());

        Ok(())
    }

    #[test]
    fn test_services_night_light_transition_failed_action_keeps_actual_state_and_reports_error()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut backend = fake(State::Active);
        backend.fail = true;

        // -- Exec & Check
        assert_eq!(
            transition(&backend, false),
            (
                Ok(State::Active),
                Some(Error::custom("Service action failed").into())
            )
        );

        Ok(())
    }

    #[test]
    fn test_services_night_light_transition_requires_matching_readback() -> Result<()> {
        // -- Setup & Fixtures
        let mut backend = fake(State::Inactive);
        backend.ignore_change = true;

        // -- Exec
        let (status, error) = transition(&backend, true);

        // -- Check
        assert_eq!(status, Ok(State::Inactive));
        assert!(error.is_some());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
    fn test_services_night_light_watch_with_reads_state_and_observes_external_changes() -> Result<()>
    {
        // -- Setup & Fixtures
        let backend = fake(State::Active);
        let state = backend.state.clone();

        // -- Exec
        let (_actions, updates) = watch_with(backend, Duration::from_millis(5))?;

        // -- Check
        let receive = || {
            for _ in 0..100 {
                if let Ok(update) = updates.try_recv() {
                    return update;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("Night Light update did not arrive");
        };
        assert!(matches!(receive(), Update::Status(Ok(State::Active))));
        *state.lock().map_err(|err| err.to_string())? = State::Inactive;
        assert!(matches!(receive(), Update::Status(Ok(State::Inactive))));
        *state.lock().map_err(|err| err.to_string())? = State::Unavailable;
        assert!(matches!(receive(), Update::Status(Ok(State::Unavailable))));

        Ok(())
    }

    #[test]
    fn test_services_night_light_parse_status_user_unit_states() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            parse_status("ActiveState=active\nLoadState=loaded\n"),
            Ok(State::Active)
        );
        assert_eq!(
            parse_status("LoadState=loaded\nActiveState=inactive\n"),
            Ok(State::Inactive)
        );
        assert_eq!(
            parse_status("LoadState=loaded\nActiveState=failed\n"),
            Ok(State::Failed)
        );
        assert_eq!(
            parse_status("LoadState=not-found\nActiveState=inactive\n"),
            Ok(State::Unavailable)
        );
        assert!(parse_status("").is_err());

        Ok(())
    }

    // -- Test Support

    struct FakeService {
        state: Arc<Mutex<State>>,
        fail: bool,
        ignore_change: bool,
    }

    impl Backend for FakeService {
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
        fn read(&self) -> Reading {
            Ok(*self.state.lock().unwrap_or_else(PoisonError::into_inner))
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
        fn set_enabled(&self, enabled: bool) -> crate::Result<()> {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if self.fail || *state == State::Unavailable {
                return Err("Service action failed".into());
            }
            if !self.ignore_change {
                *state = if enabled {
                    State::Active
                } else {
                    State::Inactive
                };
            }
            Ok(())
        }
    }

    fn fake(state: State) -> FakeService {
        FakeService {
            state: Arc::new(Mutex::new(state)),
            fail: false,
            ignore_change: false,
        }
    }
}

// endregion: --- Tests
