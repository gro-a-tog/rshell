//! D-Bus service adapter pattern.
//!
#![allow(dead_code)]
//! Defines the trait all device/media/weather adapters implement, plus a
//! fake in-memory adapter so the coordinator integration is testable without
//! a real D-Bus bus or running daemons.
//!
//! Real adapters (PipeWire volume, UPower battery, NetworkManager, BlueZ,
//! MPRIS, weather) implement this trait by talking to the session bus. The
//! trait surface is intentionally small: snapshot the current state, then
//! poll for events. All parsing is pure Rust.

use std::fmt;

use crate::services::device_state::{DeviceAction, DeviceServiceState};

/// Error speaking over D-Bus to a service daemon.
#[derive(Debug)]
pub enum DbusError {
    ConnectionFailed(String),
    MessageFailed(String),
    Unknown(String),
}

impl fmt::Display for DbusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConnectionFailed(msg) => write!(f, "dbus connection failed: {msg}"),
            Self::MessageFailed(msg) => write!(f, "dbus message failed: {msg}"),
            Self::Unknown(msg) => write!(f, "dbus error: {msg}"),
        }
    }
}

impl std::error::Error for DbusError {}

/// One typed event emitted by a service adapter.
///
/// Adapters translate D-Bus signals/property changes into these events. The
/// coordinator applies them to confirmed [`DeviceServiceState`].
#[derive(Clone, Debug, PartialEq)]
pub enum ServiceEvent {
    VolumeChanged {
        sink: String,
        volume: u8,
        muted: bool,
    },
    BrightnessChanged {
        device: String,
        level: u8,
    },
    BatteryChanged {
        percentage: u8,
        charging: bool,
        time_remaining: Option<u64>,
    },
    NetworkChanged {
        interface: String,
        state: crate::services::device_state::InterfaceState,
    },
    BluetoothPoweredChanged {
        powered: bool,
    },
    BluetoothDeviceAdded {
        device: crate::services::device_state::BluetoothDevice,
    },
    BluetoothDeviceRemoved {
        address: String,
    },
    BluetoothDeviceConnectedChanged {
        address: String,
        connected: bool,
    },
    MediaPlayerChanged {
        player: String,
        status: crate::services::device_state::PlaybackStatus,
        title: String,
        artist: String,
    },
    WeatherChanged {
        location: String,
        temperature_celsius: f64,
        condition: String,
    },
    DaemonGone,
    DaemonBack,
}

/// Capability reported by an adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    Volume,
    Brightness,
    Battery,
    Network,
    Bluetooth,
    Media,
    Weather,
}

/// A service adapter talks to one D-Bus daemon and emits typed events.
///
/// Implementations own the bus connection. Tests substitute a fake adapter.
pub trait ServiceAdapter: fmt::Debug + Send + Sync {
    /// A short stable name for logging and capability checks.
    fn name(&self) -> &str;

    /// Capabilities this adapter provides.
    fn capabilities(&self) -> Vec<Capability>;

    /// Take a full snapshot of current service state into `state`.
    fn snapshot(&mut self, state: &mut DeviceServiceState) -> Result<(), DbusError>;

    /// Poll the bus for events since the last call and apply them to `state`.
    /// Returns any actions the adapter wants the coordinator to begin.
    fn poll_events(
        &mut self,
        state: &mut DeviceServiceState,
    ) -> Result<Vec<DeviceAction>, DbusError>;
}

/// A fake adapter backed by an in-memory event queue. Used by tests.
#[derive(Debug, Default)]
pub struct FakeServiceAdapter {
    name: String,
    capabilities: Vec<Capability>,
    events: Vec<ServiceEvent>,
}

impl FakeServiceAdapter {
    pub fn new(name: impl Into<String>, capabilities: Vec<Capability>) -> Self {
        Self {
            name: name.into(),
            capabilities,
            events: Vec::new(),
        }
    }

    pub fn push_event(&mut self, event: ServiceEvent) {
        self.events.push(event);
    }
}

impl ServiceAdapter for FakeServiceAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Vec<Capability> {
        self.capabilities.clone()
    }

    fn snapshot(&mut self, state: &mut DeviceServiceState) -> Result<(), DbusError> {
        for event in self.events.drain(..) {
            apply_event(state, &event);
        }
        Ok(())
    }

    fn poll_events(
        &mut self,
        _state: &mut DeviceServiceState,
    ) -> Result<Vec<DeviceAction>, DbusError> {
        // The fake has no user-initiated actions; events are applied in snapshot.
        Ok(Vec::new())
    }
}

/// Apply one service event to confirmed state.
pub fn apply_event(state: &mut DeviceServiceState, event: &ServiceEvent) {
    match event {
        ServiceEvent::VolumeChanged {
            sink,
            volume,
            muted,
        } => {
            state.set_volume(sink.clone(), *volume);
            state.set_muted(sink, *muted);
        }
        ServiceEvent::BrightnessChanged { device, level } => {
            state.set_brightness(device.clone(), *level);
        }
        ServiceEvent::BatteryChanged {
            percentage,
            charging,
            time_remaining,
        } => {
            state.set_battery(crate::services::device_state::BatteryState {
                device: "BAT0".to_owned(),
                percentage: *percentage,
                charging: *charging,
                discharging: false,
                time_remaining: *time_remaining,
            });
        }
        ServiceEvent::NetworkChanged {
            interface,
            state: net_state,
        } => {
            state.set_network(crate::services::device_state::NetworkState {
                interface: interface.clone(),
                r#type: crate::services::device_state::NetworkType::Wifi,
                state: *net_state,
                ipv4: None,
            });
        }
        ServiceEvent::BluetoothPoweredChanged { powered } => {
            state.set_bluetooth_powered(*powered);
        }
        ServiceEvent::BluetoothDeviceAdded { device } => {
            state.add_bluetooth_device(device.clone());
        }
        ServiceEvent::BluetoothDeviceRemoved { address } => {
            state.remove_bluetooth_device(address);
        }
        ServiceEvent::BluetoothDeviceConnectedChanged { address, connected } => {
            state.set_bluetooth_device_connected(address, *connected);
        }
        ServiceEvent::MediaPlayerChanged {
            player,
            status,
            title,
            artist,
        } => {
            let mut p = crate::services::device_state::MediaPlayerState::new(player.clone());
            p.status = *status;
            p.title = title.clone();
            p.artist = artist.clone();
            state.set_media_player(p);
        }
        ServiceEvent::WeatherChanged {
            location,
            temperature_celsius,
            condition,
        } => {
            state.set_weather(crate::services::device_state::WeatherState {
                location: location.clone(),
                temperature_celsius: *temperature_celsius,
                condition: condition.clone(),
                updated_at_seconds: 0,
            });
        }
        ServiceEvent::DaemonGone | ServiceEvent::DaemonBack => {
            // Daemon lifecycle handled by the coordinator (reconnect/reset).
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_adapter_applies_volume_event_in_snapshot() {
        let mut adapter = FakeServiceAdapter::new("fake-volume", vec![Capability::Volume]);
        let mut state = crate::services::device_state::DeviceServiceState::new();
        adapter.push_event(ServiceEvent::VolumeChanged {
            sink: "sink-0".to_owned(),
            volume: 70,
            muted: false,
        });
        adapter.snapshot(&mut state).expect("snapshot succeeds");
        assert_eq!(state.volume("sink-0").unwrap().volume, 70);
        assert!(!state.volume("sink-0").unwrap().is_muted());
    }

    #[test]
    fn fake_adapter_applies_bluetooth_and_media_events() {
        let mut adapter =
            FakeServiceAdapter::new("fake-all", vec![Capability::Bluetooth, Capability::Media]);
        let mut state = crate::services::device_state::DeviceServiceState::new();
        adapter.push_event(ServiceEvent::BluetoothPoweredChanged { powered: true });
        adapter.push_event(ServiceEvent::MediaPlayerChanged {
            player: "spotify".to_owned(),
            status: crate::services::device_state::PlaybackStatus::Playing,
            title: "Song".to_owned(),
            artist: "Artist".to_owned(),
        });
        adapter.snapshot(&mut state).expect("snapshot succeeds");
        assert!(state.bluetooth().powered);
        assert_eq!(
            state.media_player("spotify").unwrap().status,
            crate::services::device_state::PlaybackStatus::Playing
        );
    }

    #[test]
    fn adapter_capabilities_are_reported() {
        let adapter =
            FakeServiceAdapter::new("fake", vec![Capability::Battery, Capability::Weather]);
        let caps: Vec<_> = adapter.capabilities();
        assert_eq!(caps.len(), 2);
        assert!(caps.contains(&Capability::Battery));
        assert!(caps.contains(&Capability::Weather));
    }
}
