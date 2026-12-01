//! MPRIS media adapter.

#[cfg(test)]
use std::collections::HashMap;
use std::sync::Arc;

use zbus::blocking::Connection;
use zbus::zvariant::Value;

use crate::Result;

/// Bus name prefix used by MPRIS players.
pub const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";

/// Object path used by MPRIS players.
pub const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";

/// Player interface used by MPRIS.
pub const MPRIS_PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";

/// Playback status reported by a player.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaStatus {
    Playing,
    Paused,
    Stopped,
}

/// One confirmed player reading.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaInfo {
    pub player: String,
    pub status: MediaStatus,
    pub title: String,
    pub artist: String,
}

/// Backend for MPRIS reads and actions. Tests use a fake backend.
pub trait MprisBackend: Send + Sync {
    /// List the bus names of known players.
    fn players(&self) -> Vec<String>;
    /// Read one player.
    fn read(&self, player: &str) -> Option<MediaInfo>;
    /// Toggle playback on one player.
    fn play_pause(&self, player: &str) -> Result<()>;
}

/// Real backend that talks to MPRIS over the session bus.
pub struct DbusBackend;

impl DbusBackend {
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn connection() -> Result<Connection> {
        Ok(Connection::session()?)
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn proxy<'a>(conn: &'a Connection, player: &'a str) -> Result<zbus::blocking::Proxy<'a>> {
        Ok(zbus::blocking::Proxy::new(
            conn,
            player,
            MPRIS_PATH,
            MPRIS_PLAYER_INTERFACE,
        )?)
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn properties_proxy<'a>(
        conn: &'a Connection,
        player: &'a str,
    ) -> Result<zbus::blocking::Proxy<'a>> {
        Ok(zbus::blocking::Proxy::new(
            conn,
            player,
            MPRIS_PATH,
            "org.freedesktop.DBus.Properties",
        )?)
    }
}

impl MprisBackend for DbusBackend {
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn players(&self) -> Vec<String> {
        let Ok(conn) = Self::connection() else {
            return Vec::new();
        };
        let Ok(proxy) = zbus::blocking::Proxy::new(
            &conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        ) else {
            return Vec::new();
        };
        let Ok(names) = proxy.call::<_, _, Vec<String>>("ListNames", &()) else {
            return Vec::new();
        };
        let mut players: Vec<String> = names
            .into_iter()
            .filter(|name| name.starts_with(MPRIS_PREFIX) && name.len() > MPRIS_PREFIX.len())
            .collect();
        players.sort();
        players
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn read(&self, player: &str) -> Option<MediaInfo> {
        let conn = Self::connection().ok()?;
        let proxy = Self::properties_proxy(&conn, player).ok()?;
        let status_value: zbus::zvariant::OwnedValue = proxy
            .call("Get", &(MPRIS_PLAYER_INTERFACE, "PlaybackStatus"))
            .ok()?;
        let status: String = status_value.downcast_ref::<String>().ok()?;
        let status = match status.as_str() {
            "Playing" => MediaStatus::Playing,
            "Paused" => MediaStatus::Paused,
            _ => MediaStatus::Stopped,
        };
        let metadata: zbus::zvariant::OwnedValue = proxy
            .call("Get", &(MPRIS_PLAYER_INTERFACE, "Metadata"))
            .ok()?;
        let Value::Dict(dict) = &*metadata else {
            return None;
        };
        let mut title = String::new();
        let mut artist = String::new();
        for (key, value) in dict.iter() {
            let Some(key) = key.downcast_ref::<String>().ok() else {
                continue;
            };
            let value = unwrap_variant(value);
            match key.as_str() {
                "xesam:title" => {
                    title = value.downcast_ref::<String>().unwrap_or_default();
                }
                "xesam:artist" => {
                    artist = match value {
                        Value::Array(items) => items
                            .iter()
                            .find_map(|item| unwrap_variant(item).downcast_ref::<String>().ok())
                            .unwrap_or_default(),
                        other => other.downcast_ref::<String>().unwrap_or_default(),
                    };
                }
                _ => {}
            }
        }
        Some(MediaInfo {
            player: player.to_owned(),
            status,
            title,
            artist,
        })
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn play_pause(&self, player: &str) -> Result<()> {
        let conn = Self::connection()?;
        let proxy = Self::proxy(&conn, player)?;
        proxy.call::<_, _, ()>("PlayPause", &())?;
        Ok(())
    }
}

/// Unwrap nested variant values.
fn unwrap_variant<'a>(value: &'a Value<'a>) -> &'a Value<'a> {
    match value {
        Value::Value(inner) => unwrap_variant(inner),
        other => other,
    }
}

/// Shared backend handle.
pub type SharedBackend = Arc<dyn MprisBackend>;

/// List known players.
pub fn players(backend: &dyn MprisBackend) -> Vec<String> {
    backend.players()
}

/// Read one player.
pub fn read(backend: &dyn MprisBackend, player: &str) -> Option<MediaInfo> {
    backend.read(player)
}

/// Toggle playback on one player.
pub fn play_pause(backend: &dyn MprisBackend, player: &str) -> Result<()> {
    backend.play_pause(player)
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::sync::{Mutex, PoisonError};

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn test_services_mpris_read_metadata_from_backend() -> Result<()> {
        // -- Setup & Fixtures
        let backend = Arc::new(FakeBackend::default());
        *backend.info.lock().map_err(|err| err.to_string())? = Some(MediaInfo {
            player: "org.mpris.MediaPlayer2.fixture".to_owned(),
            status: MediaStatus::Playing,
            title: "Track".to_owned(),
            artist: "Artist".to_owned(),
        });

        // -- Exec
        let info =
            read(&*backend, "org.mpris.MediaPlayer2.fixture").ok_or("Should read the player")?;

        // -- Check
        assert_eq!(info.title, "Track");
        assert_eq!(info.artist, "Artist");
        assert_eq!(info.status, MediaStatus::Playing);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn test_services_mpris_play_pause_reaches_backend() -> Result<()> {
        // -- Setup & Fixtures
        let backend = Arc::new(FakeBackend::default());

        // -- Exec
        play_pause(&*backend, "org.mpris.MediaPlayer2.fixture")?;

        // -- Check
        assert_eq!(
            backend.play_pauses.lock().map_err(|err| err.to_string())?[0],
            "org.mpris.MediaPlayer2.fixture"
        );

        Ok(())
    }

    // -- Test Support

    #[derive(Default)]
    struct FakeBackend {
        players: Mutex<Vec<String>>,
        info: Mutex<Option<MediaInfo>>,
        play_pauses: Mutex<Vec<String>>,
    }

    impl MprisBackend for FakeBackend {
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
        fn players(&self) -> Vec<String> {
            self.players
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
        fn read(&self, _player: &str) -> Option<MediaInfo> {
            self.info
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
        fn play_pause(&self, player: &str) -> crate::Result<()> {
            self.play_pauses
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(player.to_owned());
            Ok(())
        }
    }
}

#[cfg(test)]
mod dbus_tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 9")]
    fn test_services_mpris_read_private_bus_metadata_and_confirms_action() -> Result<()> {
        // -- Setup & Fixtures
        let calls = Arc::new(AtomicUsize::new(0));
        let conn = zbus::blocking::connection::Builder::session()?
            .name("org.mpris.MediaPlayer2.fixture")?
            .serve_at(
                MPRIS_PATH,
                FixturePlayer {
                    status: "Playing".to_owned(),
                    title: "Fixture Track".to_owned(),
                    artist: "Fixture Artist".to_owned(),
                    play_pause_calls: calls.clone(),
                },
            )?
            .build()?;
        let backend = DbusBackend;

        // -- Exec & Check
        let players = players(&backend);
        assert!(
            players
                .iter()
                .any(|name| name == "org.mpris.MediaPlayer2.fixture"),
            "fixture player not listed: {players:?}"
        );

        let info =
            read(&backend, "org.mpris.MediaPlayer2.fixture").ok_or("Should read the player")?;
        assert_eq!(info.title, "Fixture Track");
        assert_eq!(info.artist, "Fixture Artist");
        assert_eq!(info.status, MediaStatus::Playing);

        play_pause(&backend, "org.mpris.MediaPlayer2.fixture")?;
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Keep the fixture connection alive until the end of the test.
        drop(conn);

        Ok(())
    }

    // -- Test Support

    /// A minimal MPRIS player used as a private-bus fixture.
    struct FixturePlayer {
        status: String,
        title: String,
        artist: String,
        play_pause_calls: Arc<AtomicUsize>,
    }

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl FixturePlayer {
        #[zbus(property)]
        fn playback_status(&self) -> String {
            self.status.clone()
        }

        #[zbus(property)]
        fn metadata(&self) -> HashMap<&'static str, Value<'static>> {
            let mut map = HashMap::new();
            map.insert("xesam:title", Value::new(self.title.clone()));
            map.insert(
                "xesam:artist",
                Value::Array(vec![Value::new(self.artist.clone())].into()),
            );
            map.insert("xesam:album", Value::new(String::from("Album")));
            map
        }

        fn play_pause(&self) {
            self.play_pause_calls.fetch_add(1, Ordering::SeqCst);
        }
    }
}

// endregion: --- Tests
