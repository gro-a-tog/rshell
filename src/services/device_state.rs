//! Pure device and media service state.
//!
//! This module contains no D-Bus, tokio, or display code. Service adapters
//! write confirmed state here.

use std::collections::BTreeMap;

/// Confirmed volume state for one sink.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VolumeState {
    pub muted: bool,
    pub volume: u8, // 0..=100
}

impl Default for VolumeState {
    fn default() -> Self {
        Self {
            muted: false,
            volume: 50,
        }
    }
}

impl VolumeState {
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
    pub percentage: u8, // 0..=100
    pub charging: bool,
    pub discharging: bool,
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
}

impl MediaPlayerState {
    #[cfg(test)]
    pub fn new(player: impl Into<String>) -> Self {
        Self {
            player: player.into(),
            status: PlaybackStatus::Stopped,
            title: String::new(),
            artist: String::new(),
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
    // --- Volume ---

    pub fn volumes(&self) -> impl Iterator<Item = &VolumeState> {
        self.volumes.values()
    }

    #[cfg(test)]
    pub fn volume(&self, sink: &str) -> Option<&VolumeState> {
        self.volumes.get(sink)
    }

    pub fn set_volume(&mut self, sink: impl Into<String>, volume: u8) {
        let volume = volume.clamp(0, 100);
        self.volumes.entry(sink.into()).or_default().volume = volume;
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

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_device_state_set_volume_clamps_and_mutes() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = DeviceServiceState::default();

        // -- Exec & Check
        state.set_volume("sink-0".to_owned(), 150);
        assert_eq!(
            state.volume("sink-0").ok_or("Should have sink-0")?.volume,
            100
        );
        state.set_volume("sink-0".to_owned(), 0);
        assert_eq!(
            state.volume("sink-0").ok_or("Should have sink-0")?.volume,
            0
        );
        state.set_muted("sink-0", true);
        assert_eq!(
            state
                .volume("sink-0")
                .ok_or("Should have sink-0")?
                .effective_volume(),
            0
        );

        Ok(())
    }

    #[test]
    fn test_services_device_state_set_media_player_updates_status() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = DeviceServiceState::default();
        let mut player = MediaPlayerState::new("spotify");
        player.status = PlaybackStatus::Playing;
        player.title = "Song".to_owned();

        // -- Exec
        state.set_media_player(player);

        // -- Check
        assert_eq!(
            state
                .media_player("spotify")
                .ok_or("Should have the spotify player")?
                .status,
            PlaybackStatus::Playing
        );

        Ok(())
    }
}

// endregion: --- Tests
