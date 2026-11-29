//! Pure device and media service state.
//!
//! This module contains no D-Bus, tokio, or display code. Service adapters
//! write confirmed state here.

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

/// Confirmed battery state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatteryState {
    pub device: String,
    pub percentage: u8, // 0..=100
    pub charging: bool,
    pub discharging: bool,
    pub time_remaining: Option<u64>, // seconds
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
    #[cfg(test)]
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

/// Confirmed device/media service state.
#[derive(Clone, Debug, Default)]
pub struct DeviceServiceState {
    volumes: BTreeMap<String, VolumeState>,
    battery: Option<BatteryState>,
    media: BTreeMap<String, MediaPlayerState>,
}

impl DeviceServiceState {
    pub fn new() -> Self {
        Self::default()
    }

    // --- Volume ---

    pub fn volumes(&self) -> impl Iterator<Item = &VolumeState> {
        self.volumes.values()
    }

    #[cfg(test)]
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

    // --- Media ---

    pub fn media_players(&self) -> impl Iterator<Item = &MediaPlayerState> {
        self.media.values()
    }

    #[cfg(test)]
    pub fn media_player(&self, player: &str) -> Option<&MediaPlayerState> {
        self.media.get(player)
    }

    pub fn set_media_player(&mut self, player: MediaPlayerState) {
        let name = player.player.clone();
        self.media.insert(name, player);
    }

    /// Remove every media player. Used when a refresh finds no player.
    pub fn clear_media_players(&mut self) {
        self.media.clear();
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
}
