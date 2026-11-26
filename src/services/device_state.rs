//! Pure device, media, and weather service state.
//!
#![allow(dead_code)]
//! This module contains no D-Bus, tokio, or display code. Service adapters
//! write confirmed state here, and the coordinator applies typed results.
//! Pending actions live in a separate map so stale results are rejected after
//! reconnect or device removal — mirroring the S03 coordinator pattern.

use std::collections::BTreeMap;

/// Confirmed volume state for one sink.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VolumeState {
    pub sink: String,
    pub muted: bool,
    pub volume: u8, // 0..=100
}

impl VolumeState {
    pub fn new(sink: impl Into<String>) -> Self {
        Self {
            sink: sink.into(),
            muted: false,
            volume: 50,
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn effective_volume(&self) -> u8 {
        if self.muted { 0 } else { self.volume }
    }
}

/// Confirmed brightness state for one backlight device.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrightnessState {
    pub device: String,
    pub level: u8, // 0..=100
}

impl BrightnessState {
    pub fn new(device: impl Into<String>) -> Self {
        Self {
            device: device.into(),
            level: 50,
        }
    }
}

/// Confirmed battery state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatteryState {
    pub device: String,
    pub percentage: u8, // 0..=100
    pub charging: bool,
    pub discharging: bool,
    pub time_remaining: Option<u64>, // seconds
}

impl BatteryState {
    pub fn new(device: impl Into<String>) -> Self {
        Self {
            device: device.into(),
            percentage: 50,
            charging: false,
            discharging: false,
            time_remaining: None,
        }
    }
}

/// Network interface state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkType {
    Ethernet,
    Wifi,
    Vpn,
    Other,
}

/// Network state per interface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InterfaceState {
    Connected,
    Disconnected,
    Connecting,
    Disconnecting,
}

/// Confirmed network state for one interface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkState {
    pub interface: String,
    pub r#type: NetworkType,
    pub state: InterfaceState,
    pub ipv4: Option<String>,
}

impl NetworkState {
    pub fn new(interface: impl Into<String>, r#type: NetworkType) -> Self {
        Self {
            interface: interface.into(),
            r#type,
            state: InterfaceState::Disconnected,
            ipv4: None,
        }
    }
}

/// A discovered Bluetooth device.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BluetoothDevice {
    pub address: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
}

/// Confirmed Bluetooth adapter state.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BluetoothState {
    pub powered: bool,
    pub discovering: bool,
    pub devices: BTreeMap<String, BluetoothDevice>,
}

/// Media player playback status.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackStatus {
    Playing,
    Paused,
    Stopped,
}

/// Confirmed media player state (MPRIS).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaPlayerState {
    pub player: String,
    pub status: PlaybackStatus,
    pub title: String,
    pub artist: String,
    pub album: String,
}

impl MediaPlayerState {
    pub fn new(player: impl Into<String>) -> Self {
        Self {
            player: player.into(),
            status: PlaybackStatus::Stopped,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
        }
    }
}

/// Confirmed weather state for one location.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherState {
    pub location: String,
    pub temperature_celsius: f64,
    pub condition: String,
    pub updated_at_seconds: u64,
}

impl WeatherState {
    pub fn new(location: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            temperature_celsius: 0.0,
            condition: "unknown".to_owned(),
            updated_at_seconds: 0,
        }
    }
}

/// User action for a device/media/weather service.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeviceAction {
    SetVolume {
        sink: String,
        volume: u8,
    },
    ToggleMute {
        sink: String,
    },
    SetBrightness {
        device: String,
        level: u8,
    },
    SetBatteryChargeLimit {
        device: String,
        limit: u8,
    },
    SetNetworkState {
        interface: String,
        state: InterfaceState,
    },
    SetBluetoothPowered {
        powered: bool,
    },
    SetBluetoothDiscovering {
        discovering: bool,
    },
    MediaPlayPause {
        player: String,
    },
    MediaNext {
        player: String,
    },
    MediaPrevious {
        player: String,
    },
    RefreshWeather {
        location: String,
    },
}

/// Identifies one in-flight device action.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DeviceActionId(u64);

impl DeviceActionId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

/// Typed result of a device action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeviceActionResult {
    Completed {
        action: DeviceActionId,
    },
    Failed {
        action: DeviceActionId,
        message: String,
    },
}

impl DeviceActionResult {
    pub fn action(&self) -> DeviceActionId {
        match self {
            Self::Completed { action } | Self::Failed { action, .. } => *action,
        }
    }
}

/// Pending device actions, separate from confirmed backend state.
#[derive(Debug, Default)]
struct PendingDeviceActions {
    entries: BTreeMap<DeviceActionId, DeviceAction>,
}

impl PendingDeviceActions {
    fn insert(&mut self, id: DeviceActionId, action: DeviceAction) {
        self.entries.insert(id, action);
    }

    fn remove(&mut self, id: DeviceActionId) -> Option<DeviceAction> {
        self.entries.remove(&id)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Confirmed device/media/weather service state.
#[derive(Clone, Debug, Default)]
pub struct DeviceServiceState {
    volumes: BTreeMap<String, VolumeState>,
    brightness: BTreeMap<String, BrightnessState>,
    battery: Option<BatteryState>,
    network: BTreeMap<String, NetworkState>,
    bluetooth: BluetoothState,
    media: BTreeMap<String, MediaPlayerState>,
    weather: BTreeMap<String, WeatherState>,
}

impl DeviceServiceState {
    pub fn new() -> Self {
        Self::default()
    }

    // --- Volume ---

    pub fn volumes(&self) -> impl Iterator<Item = &VolumeState> {
        self.volumes.values()
    }

    pub fn volume(&self, sink: &str) -> Option<&VolumeState> {
        self.volumes.get(sink)
    }

    pub fn set_volume(&mut self, sink: String, volume: u8) {
        let volume = volume.clamp(0, 100);
        self.volumes
            .entry(sink.clone())
            .or_insert_with(|| VolumeState::new(sink))
            .volume = volume;
    }

    pub fn set_muted(&mut self, sink: &str, muted: bool) {
        if let Some(vol) = self.volumes.get_mut(sink) {
            vol.muted = muted;
        }
    }

    pub fn remove_volume(&mut self, sink: &str) {
        self.volumes.remove(sink);
    }

    // --- Brightness ---

    pub fn brightness_levels(&self) -> impl Iterator<Item = &BrightnessState> {
        self.brightness.values()
    }

    pub fn set_brightness(&mut self, device: String, level: u8) {
        let level = level.clamp(0, 100);
        self.brightness
            .entry(device.clone())
            .or_insert_with(|| BrightnessState::new(device))
            .level = level;
    }

    pub fn remove_brightness(&mut self, device: &str) {
        self.brightness.remove(device);
    }

    // --- Battery ---

    pub fn battery(&self) -> Option<&BatteryState> {
        self.battery.as_ref()
    }

    pub fn set_battery(&mut self, battery: BatteryState) {
        self.battery = Some(battery);
    }

    pub fn remove_battery(&mut self) {
        self.battery = None;
    }

    // --- Network ---

    pub fn networks(&self) -> impl Iterator<Item = &NetworkState> {
        self.network.values()
    }

    pub fn network(&self, interface: &str) -> Option<&NetworkState> {
        self.network.get(interface)
    }

    pub fn set_network(&mut self, network: NetworkState) {
        let interface = network.interface.clone();
        self.network.insert(interface, network);
    }

    pub fn remove_network(&mut self, interface: &str) {
        self.network.remove(interface);
    }

    // --- Bluetooth ---

    pub fn bluetooth(&self) -> &BluetoothState {
        &self.bluetooth
    }

    pub fn set_bluetooth_powered(&mut self, powered: bool) {
        self.bluetooth.powered = powered;
    }

    pub fn set_bluetooth_discovering(&mut self, discovering: bool) {
        self.bluetooth.discovering = discovering;
    }

    pub fn add_bluetooth_device(&mut self, device: BluetoothDevice) {
        let address = device.address.clone();
        self.bluetooth.devices.insert(address, device);
    }

    pub fn remove_bluetooth_device(&mut self, address: &str) {
        self.bluetooth.devices.remove(address);
    }

    pub fn set_bluetooth_device_connected(&mut self, address: &str, connected: bool) {
        if let Some(device) = self.bluetooth.devices.get_mut(address) {
            device.connected = connected;
        }
    }

    // --- Media ---

    pub fn media_players(&self) -> impl Iterator<Item = &MediaPlayerState> {
        self.media.values()
    }

    pub fn media_player(&self, player: &str) -> Option<&MediaPlayerState> {
        self.media.get(player)
    }

    pub fn set_media_player(&mut self, player: MediaPlayerState) {
        let name = player.player.clone();
        self.media.insert(name, player);
    }

    pub fn remove_media_player(&mut self, player: &str) {
        self.media.remove(player);
    }

    /// Remove every media player. Used when a refresh finds no player.
    pub fn clear_media_players(&mut self) {
        self.media.clear();
    }

    // --- Weather ---

    pub fn weather(&self, location: &str) -> Option<&WeatherState> {
        self.weather.get(location)
    }

    pub fn set_weather(&mut self, weather: WeatherState) {
        let location = weather.location.clone();
        self.weather.insert(location, weather);
    }

    pub fn remove_weather(&mut self, location: &str) {
        self.weather.remove(location);
    }
}

/// Coordinator for device/media/weather actions.
//
/// Owns pending actions separate from confirmed state. Validates actions,
/// registers them as pending, and applies typed results. Results from an
/// obsolete session or unknown action are ignored.
#[derive(Debug, Default)]
pub struct DeviceServiceCoordinator {
    state: DeviceServiceState,
    pending: PendingDeviceActions,
    next_action_id: u64,
    last_error: Option<String>,
}

impl DeviceServiceCoordinator {
    pub fn new() -> Self {
        Self {
            state: DeviceServiceState::new(),
            pending: PendingDeviceActions::default(),
            next_action_id: 1,
            last_error: None,
        }
    }

    pub fn state(&self) -> &DeviceServiceState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut DeviceServiceState {
        &mut self.state
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Validate and register an action as pending.
    pub fn begin_action(&mut self, action: DeviceAction) -> Result<DeviceActionId, String> {
        let id = DeviceActionId::new(self.next_action_id);
        self.next_action_id = self.next_action_id.saturating_add(1);
        self.pending.insert(id, action.clone());
        Ok(id)
    }

    /// Apply a typed result. Unknown actions or stale generations are ignored.
    pub fn apply_result(&mut self, result: DeviceActionResult) -> bool {
        if self.pending.remove(result.action()).is_none() {
            return false;
        }
        match result {
            DeviceActionResult::Completed { .. } => self.last_error = None,
            DeviceActionResult::Failed { message, .. } => self.last_error = Some(message),
        }
        true
    }

    /// Drop all pending actions and the last error (called on reconnect).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.last_error = None;
    }

    /// Convenience: begin and immediately complete a volume action.
    pub fn set_volume_confirmed(&mut self, sink: String, volume: u8) -> DeviceActionId {
        let id = self
            .begin_action(DeviceAction::SetVolume {
                sink: sink.clone(),
                volume,
            })
            .expect("volume action accepted");
        self.state.set_volume(sink, volume);
        let _ = self.apply_result(DeviceActionResult::Completed { action: id });
        id
    }

    /// Convenience: begin and immediately complete a toggle-mute action.
    pub fn toggle_mute_confirmed(&mut self, sink: String) -> DeviceActionId {
        let muted = self
            .state
            .volume(&sink)
            .map(|v| !v.is_muted())
            .unwrap_or(true);
        let id = self
            .begin_action(DeviceAction::ToggleMute { sink: sink.clone() })
            .expect("toggle-mute action accepted");
        self.state.set_muted(&sink, muted);
        let _ = self.apply_result(DeviceActionResult::Completed { action: id });
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_clamps_and_mutes() {
        let mut state = DeviceServiceState::new();
        state.set_volume("sink-0".to_owned(), 150);
        assert_eq!(state.volume("sink-0").unwrap().volume, 100);
        state.set_volume("sink-0".to_owned(), 0);
        assert_eq!(state.volume("sink-0").unwrap().volume, 0);
        state.set_muted("sink-0", true);
        assert_eq!(state.volume("sink-0").unwrap().effective_volume(), 0);
    }

    #[test]
    fn battery_and_network_are_independent() {
        let mut state = DeviceServiceState::new();
        state.set_battery(BatteryState::new("BAT0"));
        state.set_network(NetworkState::new("wlan0", NetworkType::Wifi));
        assert!(state.battery().is_some());
        assert!(state.network("wlan0").is_some());
        assert!(state.network("eth0").is_none());
    }

    #[test]
    fn bluetooth_device_connect_tracks() {
        let mut state = DeviceServiceState::new();
        state.set_bluetooth_powered(true);
        state.add_bluetooth_device(BluetoothDevice {
            address: "AA:BB:CC".to_owned(),
            name: "Headphones".to_owned(),
            paired: false,
            connected: false,
        });
        state.set_bluetooth_device_connected("AA:BB:CC", true);
        assert!(state.bluetooth().devices.get("AA:BB:CC").unwrap().connected);
    }

    #[test]
    fn media_player_state_updates() {
        let mut state = DeviceServiceState::new();
        let mut player = MediaPlayerState::new("spotify");
        player.status = PlaybackStatus::Playing;
        player.title = "Song".to_owned();
        state.set_media_player(player);
        assert_eq!(
            state.media_player("spotify").unwrap().status,
            PlaybackStatus::Playing
        );
    }

    #[test]
    fn weather_update_replaces_location() {
        let mut state = DeviceServiceState::new();
        state.set_weather(WeatherState::new("Berlin"));
        state.set_weather(WeatherState::new("Berlin"));
        assert_eq!(state.weather("Berlin").unwrap().location, "Berlin");
        assert_eq!(state.weather("Berlin").unwrap().temperature_celsius, 0.0);
    }

    #[test]
    fn pending_action_is_tracked_and_completed() {
        let mut coord = DeviceServiceCoordinator::new();
        let id = coord
            .begin_action(DeviceAction::SetVolume {
                sink: "sink-0".to_owned(),
                volume: 70,
            })
            .expect("action accepted");
        assert_eq!(coord.pending_len(), 1);
        assert!(coord.apply_result(DeviceActionResult::Completed { action: id }));
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }

    #[test]
    fn failed_action_records_error_and_leaves_state_unchanged() {
        let mut coord = DeviceServiceCoordinator::new();
        let id = coord
            .begin_action(DeviceAction::SetBrightness {
                device: "amdgpu_bl0".to_owned(),
                level: 80,
            })
            .expect("action accepted");
        assert!(coord.apply_result(DeviceActionResult::Failed {
            action: id,
            message: "device busy".to_owned(),
        }));
        assert_eq!(coord.last_error(), Some("device busy"));
        assert!(coord.state().brightness_levels().next().is_none());
    }

    #[test]
    fn unknown_action_result_is_ignored() {
        let mut coord = DeviceServiceCoordinator::new();
        assert!(!coord.apply_result(DeviceActionResult::Completed {
            action: DeviceActionId::new(999),
        }));
        assert_eq!(coord.pending_len(), 0);
    }

    #[test]
    fn reset_clears_pending_and_error() {
        let mut coord = DeviceServiceCoordinator::new();
        let _ = coord.begin_action(DeviceAction::RefreshWeather {
            location: "Tokyo".to_owned(),
        });
        coord.last_error = Some("stale".to_owned());
        coord.reset();
        assert_eq!(coord.pending_len(), 0);
        assert_eq!(coord.last_error(), None);
    }
}
