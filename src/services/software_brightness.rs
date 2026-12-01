//! Session-scoped brightness through Hyprland's output color matrices.

use std::collections::BTreeMap;

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_output, wl_registry},
};

mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_scanner::generate_client_code;

    mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_scanner::generate_interfaces;

        generate_interfaces!("protocols/hyprland-ctm-control-v1.xml");
    }

    use self::__interfaces::*;
    generate_client_code!("protocols/hyprland-ctm-control-v1.xml");
}

use protocol::hyprland_ctm_control_manager_v1::{self as ctm, HyprlandCtmControlManagerV1};

use super::display_socket::{self, DisplaySocket};
use crate::Result;

const NEUTRAL: u8 = 100;
const MINIMUM: u8 = 10;

#[derive(Default)]
struct State {
    outputs: BTreeMap<u32, Output>,
    blocked: bool,
}

struct Output {
    handle: wl_output::WlOutput,
    name: Option<String>,
    brightness: u8,
}

pub(super) struct SoftwareBrightness {
    globals: GlobalList,
    queue: EventQueue<State>,
    state: State,
    manager: Option<HyprlandCtmControlManagerV1>,
    disconnected: bool,
}

impl SoftwareBrightness {
    /// Open a connection of its own to `display`, the shell's display.
    pub(super) fn connect(display: Option<&DisplaySocket>) -> Result<Self> {
        let connection = display_socket::connect_to(display)?;
        let (globals, queue) = registry_queue_init(&connection)?;
        Ok(Self {
            globals,
            queue,
            state: State::default(),
            manager: None,
            disconnected: false,
        })
    }

    pub(super) fn disconnected(&self) -> bool {
        self.disconnected
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn roundtrip(&mut self) -> Result<()> {
        self.queue
            .roundtrip(&mut self.state)
            .map(|_| ())
            .map_err(|error| {
                self.disconnected = true;
                error.into()
            })
    }

    fn find_output(&mut self, name: &str) -> Result<u32> {
        self.roundtrip()?;
        let globals = self.globals.contents().clone_list();
        if !globals.iter().any(|global| {
            global.interface == HyprlandCtmControlManagerV1::interface().name && global.version >= 2
        }) {
            return Err("Hyprland software brightness requires color matrix control v2".into());
        }
        self.state.outputs.retain(|id, output| {
            let present = globals.iter().any(|global| global.name == *id);
            if !present {
                output.handle.release();
            }
            present
        });
        if self
            .state
            .outputs
            .values()
            .all(|output| output.brightness == NEUTRAL)
        {
            self.release_manager();
        }
        let queue = self.queue.handle();
        for global in globals.into_iter().filter(|global| {
            global.interface == wl_output::WlOutput::interface().name && global.version >= 4
        }) {
            self.state
                .outputs
                .entry(global.name)
                .or_insert_with(|| Output {
                    handle: self
                        .globals
                        .registry()
                        .bind(global.name, 4, &queue, global.name),
                    name: None,
                    brightness: NEUTRAL,
                });
        }
        self.roundtrip()?;
        let mut matches = self
            .state
            .outputs
            .iter()
            .filter(|(_, output)| output.name.as_deref() == Some(name));
        let (id, _) = matches.next().ok_or("Wayland output is unavailable")?;
        if matches.next().is_some() {
            return Err("Wayland output name is ambiguous".into());
        }
        Ok(*id)
    }

    fn release_manager(&mut self) {
        if let Some(manager) = self.manager.take() {
            manager.destroy();
        }
    }

    pub(super) fn read(&mut self, name: &str) -> Result<u8> {
        let id = self.find_output(name)?;
        Ok(self.state.outputs[&id].brightness)
    }

    pub(super) fn adjust(&mut self, name: &str, delta: i8) -> Result<u8> {
        let id = self.find_output(name)?;
        let previous = self.state.outputs[&id].brightness;
        let next = adjusted_level(previous, delta);
        if next == previous {
            return Ok(previous);
        }
        if self.manager.is_none() {
            self.state.blocked = false;
            let manager: HyprlandCtmControlManagerV1 =
                self.globals.bind(&self.queue.handle(), 2..=2, ())?;
            self.roundtrip()?;
            if self.state.blocked {
                manager.destroy();
                self.roundtrip()?;
                return Err("Another client owns Hyprland color matrix control".into());
            }
            self.manager = Some(manager);
        }
        if self.state.outputs.iter().all(|(&other, output)| {
            if other == id {
                next == NEUTRAL
            } else {
                output.brightness == NEUTRAL
            }
        }) {
            self.release_manager();
        } else if let Some(manager) = &self.manager {
            let factor = f64::from(next) / 100.;
            let output = &self.state.outputs[&id].handle;
            manager.set_ctm_for_output(output, factor, 0., 0., 0., factor, 0., 0., 0., factor);
            manager.commit();
        }
        self.roundtrip()?;
        self.state
            .outputs
            .get_mut(&id)
            .ok_or("Wayland output is unavailable")?
            .brightness = next;
        Ok(next)
    }
}

fn adjusted_level(current: u8, delta: i8) -> u8 {
    (i16::from(current) + i16::from(delta)).clamp(i16::from(MINIMUM), i16::from(NEUTRAL)) as u8
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(output) = state.outputs.get_mut(id)
        {
            output.name = Some(name);
        }
    }
}

impl Dispatch<HyprlandCtmControlManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &HyprlandCtmControlManagerV1,
        event: ctm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ctm::Event::Blocked) {
            state.blocked = true;
        }
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_software_brightness_adjusted_level_stays_between_visible_and_neutral()
    -> Result<()> {
        // -- Exec & Check
        assert_eq!(adjusted_level(100, -10), 90);
        assert_eq!(adjusted_level(90, 20), 100);
        assert_eq!(adjusted_level(10, -20), 10);

        Ok(())
    }
}

// endregion: --- Tests
