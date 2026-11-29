//! Session Night Light via the compositor's per-output gamma protocol.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{Seek, Write},
    os::{fd::AsFd, unix::net::UnixStream},
};

use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_output, wl_registry},
};
use wayland_protocols_wlr::gamma_control::v1::client::{
    zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1 as Manager,
    zwlr_gamma_control_v1::{Event, ZwlrGammaControlV1 as Gamma},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Status {
    Starting,
    Active { warmed: usize, outputs: usize },
    Unavailable(String),
}

/// Local-hour schedule with a range that spans midnight.
pub fn scheduled_at(hour: u32) -> bool {
    !(6..20).contains(&hour)
}

/// Dropping the handle closes the control stream. The worker then releases
/// the Wayland connection and the compositor restores the original tables.
pub struct NightLight {
    _control: UnixStream,
}

impl NightLight {
    pub fn start() -> std::io::Result<(Self, async_channel::Receiver<Status>)> {
        let (control, worker) = UnixStream::pair()?;
        let (status, updates) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("rshell-night-light".to_owned())
            .spawn(move || {
                if gammastep_active() {
                    let _ = status.try_send(Status::Unavailable(
                        "Gammastep is managing Night Light".into(),
                    ));
                    return;
                }
                if let Err(error) = run(worker, status.clone()) {
                    let _ = status.try_send(Status::Unavailable(error.to_string()));
                }
            })?;
        Ok((Self { _control: control }, updates))
    }
}

fn gammastep_active() -> bool {
    use zbus::blocking::{Proxy, connection::Builder};
    use zbus::zvariant::OwnedObjectPath;
    let result = (|| {
        let bus = Builder::session()?
            .method_timeout(std::time::Duration::from_secs(1))
            .build()?;
        let manager = Proxy::new(
            &bus,
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
        )?;
        let path: OwnedObjectPath = manager.call("GetUnit", &("gammastep.service",))?;
        let unit = Proxy::new(
            &bus,
            "org.freedesktop.systemd1",
            path.as_str(),
            "org.freedesktop.systemd1.Unit",
        )?;
        unit.get_property::<String>("ActiveState")
    })();
    matches!(result.as_deref(), Ok("active" | "activating" | "reloading"))
}

struct Output {
    handle: wl_output::WlOutput,
    gamma: Option<Gamma>,
    warmed: bool,
}

struct State {
    manager: Manager,
    outputs: BTreeMap<u32, Output>,
    statuses: async_channel::Sender<Status>,
    previous: Status,
    initialized: bool,
}

impl State {
    fn report(&mut self) {
        if !self.initialized {
            return;
        }
        let warmed = self.outputs.values().filter(|output| output.warmed).count();
        let status = if warmed > 0 {
            Status::Active {
                warmed,
                outputs: self.outputs.len(),
            }
        } else if self.outputs.values().any(|output| output.gamma.is_some()) {
            Status::Starting
        } else {
            Status::Unavailable("No output granted gamma control".to_owned())
        };
        if status != self.previous {
            self.previous = status.clone();
            let _ = self.statuses.try_send(status);
        }
    }

    fn add_output(
        &mut self,
        registry: &wl_registry::WlRegistry,
        name: u32,
        version: u32,
        queue: &QueueHandle<Self>,
    ) {
        if self.outputs.contains_key(&name) {
            return;
        }
        let handle = registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), queue, ());
        let gamma = self.manager.get_gamma_control(&handle, queue, name);
        self.outputs.insert(
            name,
            Output {
                handle,
                gamma: Some(gamma),
                warmed: false,
            },
        );
    }
}

fn run(
    control: UnixStream,
    statuses: async_channel::Sender<Status>,
) -> Result<(), Box<dyn std::error::Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
    let qh = queue.handle();
    let manager = globals.bind(&qh, 1..=1, ())?;
    let mut state = State {
        manager,
        outputs: BTreeMap::new(),
        statuses,
        previous: Status::Starting,
        initialized: false,
    };
    for global in globals.contents().clone_list() {
        if global.interface == "wl_output" {
            state.add_output(globals.registry(), global.name, global.version, &qh);
        }
    }
    // Collect sizes and then let the compositor process the submitted ramps.
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    state.initialized = true;
    state.report();
    let result =
        super::popup_backdrop::run_with_control(&mut queue, &mut state, control, |_| false);
    for output in state.outputs.into_values() {
        if let Some(gamma) = output.gamma {
            gamma.destroy();
        }
    }
    let _ = queue.flush();
    result
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == "wl_output" => {
                state.add_output(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(output) = state.outputs.remove(&name) {
                    if let Some(gamma) = output.gamma {
                        gamma.destroy();
                    }
                    if output.handle.version() >= 3 {
                        output.handle.release();
                    }
                }
            }
            _ => return,
        }
        state.report();
    }
}

impl Dispatch<Gamma, u32> for State {
    fn event(
        state: &mut Self,
        gamma: &Gamma,
        event: Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(name) else {
            return;
        };
        match event {
            Event::GammaSize { size } => {
                if let Ok(file) = gamma_table(size) {
                    gamma.set_gamma(file.as_fd());
                    output.warmed = true;
                } else {
                    gamma.destroy();
                    output.gamma = None;
                }
            }
            Event::Failed => {
                gamma.destroy();
                output.gamma = None;
                output.warmed = false;
            }
            _ => return,
        }
        state.report();
    }
}

fn ramps(size: u32) -> Option<Vec<u8>> {
    if !(2..=65_536).contains(&size) {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize * 6);
    for gain in [100, 83, 62] {
        for index in 0..size {
            let level = u64::from(index) * u64::from(u16::MAX) * gain / (u64::from(size - 1) * 100);
            bytes.extend_from_slice(&(level as u16).to_ne_bytes());
        }
    }
    Some(bytes)
}

fn gamma_table(size: u32) -> std::io::Result<File> {
    let bytes = ramps(size).ok_or_else(|| std::io::Error::other("unsupported gamma table size"))?;
    let mut file = File::from(memfd_create("rshell-night-light", MemfdFlags::CLOEXEC)?);
    file.write_all(&bytes)?;
    file.rewind()?;
    Ok(file)
}

delegate_noop!(State: ignore Manager);
delegate_noop!(State: ignore wl_output::WlOutput);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_crosses_midnight() {
        for (hour, enabled) in [
            (0, true),
            (5, true),
            (6, false),
            (19, false),
            (20, true),
            (23, true),
        ] {
            assert_eq!(scheduled_at(hour), enabled);
        }
    }

    #[test]
    fn warm_gamma_tables_are_bounded_and_have_three_monotonic_channels() {
        assert!(ramps(0).is_none());
        assert!(ramps(u32::MAX).is_none());
        let bytes = ramps(128).unwrap();
        let levels = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_ne_bytes(*pair))
            .collect::<Vec<_>>();
        assert_eq!(levels.len(), 384);
        for channel in levels.as_chunks::<128>().0 {
            assert_eq!(channel[0], 0);
            assert!(channel.is_sorted());
        }
        assert_eq!(levels[127], u16::MAX);
        assert!(levels[127] > levels[255] && levels[255] > levels[383]);
    }
}
