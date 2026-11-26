//! MPRIS media adapter.
//!
#![allow(dead_code)]

#[cfg(test)]
use std::collections::HashMap;
use std::sync::Arc;

use zbus::blocking::Connection;
use zbus::zvariant::Value;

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
    pub album: String,
}

/// A confirmed media action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaAction {
    PlayPause,
    Next,
    Previous,
}

impl MediaAction {
    pub fn method_name(self) -> &'static str {
        match self {
            Self::PlayPause => "PlayPause",
            Self::Next => "Next",
            Self::Previous => "Previous",
        }
    }
}

/// Backend for MPRIS reads and actions. Tests use a fake backend.
pub trait MprisBackend: Send + Sync {
    /// List the bus names of known players.
    fn players(&self) -> Vec<String>;
    /// Read one player.
    fn read(&self, player: &str) -> Option<MediaInfo>;
    /// Run a confirmed action on one player.
    fn action(&self, player: &str, action: MediaAction) -> Result<(), String>;
}

/// Real backend that talks to MPRIS over the session bus.
pub struct DbusBackend;

impl DbusBackend {
    fn connection() -> Result<Connection, String> {
        Connection::session().map_err(|e| e.to_string())
    }

    fn proxy<'a>(
        conn: &'a Connection,
        player: &'a str,
    ) -> Result<zbus::blocking::Proxy<'a>, String> {
        zbus::blocking::Proxy::new(conn, player, MPRIS_PATH, MPRIS_PLAYER_INTERFACE)
            .map_err(|e| e.to_string())
    }

    fn properties_proxy<'a>(
        conn: &'a Connection,
        player: &'a str,
    ) -> Result<zbus::blocking::Proxy<'a>, String> {
        zbus::blocking::Proxy::new(conn, player, MPRIS_PATH, "org.freedesktop.DBus.Properties")
            .map_err(|e| e.to_string())
    }
}

impl MprisBackend for DbusBackend {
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
        let mut album = String::new();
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
                "xesam:album" => {
                    album = value.downcast_ref::<String>().unwrap_or_default();
                }
                _ => {}
            }
        }
        Some(MediaInfo {
            player: player.to_owned(),
            status,
            title,
            artist,
            album,
        })
    }

    fn action(&self, player: &str, action: MediaAction) -> Result<(), String> {
        let conn = Self::connection()?;
        let proxy = Self::proxy(&conn, player)?;
        proxy
            .call::<_, _, ()>(action.method_name(), &())
            .map_err(|e| e.to_string())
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

/// Run a confirmed action.
pub fn action(backend: &dyn MprisBackend, player: &str, action: MediaAction) -> Result<(), String> {
    backend.action(player, action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeBackend {
        players: Mutex<Vec<String>>,
        info: Mutex<Option<MediaInfo>>,
        actions: Mutex<Vec<(String, MediaAction)>>,
    }

    impl FakeBackend {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                players: Mutex::new(Vec::new()),
                info: Mutex::new(None),
                actions: Mutex::new(Vec::new()),
            })
        }
    }

    impl MprisBackend for FakeBackend {
        fn players(&self) -> Vec<String> {
            self.players.lock().unwrap().clone()
        }
        fn read(&self, _player: &str) -> Option<MediaInfo> {
            self.info.lock().unwrap().clone()
        }
        fn action(&self, player: &str, action: MediaAction) -> Result<(), String> {
            self.actions
                .lock()
                .unwrap()
                .push((player.to_owned(), action));
            Ok(())
        }
    }

    #[test]
    fn metadata_is_read_from_backend() {
        let backend = FakeBackend::new();
        *backend.info.lock().unwrap() = Some(MediaInfo {
            player: "org.mpris.MediaPlayer2.fixture".to_owned(),
            status: MediaStatus::Playing,
            title: "Track".to_owned(),
            artist: "Artist".to_owned(),
            album: "Album".to_owned(),
        });
        let info = read(&*backend, "org.mpris.MediaPlayer2.fixture").unwrap();
        assert_eq!(info.title, "Track");
        assert_eq!(info.artist, "Artist");
        assert_eq!(info.status, MediaStatus::Playing);
    }

    #[test]
    fn action_reaches_backend() {
        let backend = FakeBackend::new();
        action(
            &*backend,
            "org.mpris.MediaPlayer2.fixture",
            MediaAction::PlayPause,
        )
        .unwrap();
        assert_eq!(
            backend.actions.lock().unwrap()[0],
            (
                "org.mpris.MediaPlayer2.fixture".to_owned(),
                MediaAction::PlayPause
            )
        );
    }

    #[test]
    fn method_names_match_mpris() {
        assert_eq!(MediaAction::PlayPause.method_name(), "PlayPause");
        assert_eq!(MediaAction::Next.method_name(), "Next");
        assert_eq!(MediaAction::Previous.method_name(), "Previous");
    }
}

#[cfg(test)]
mod dbus_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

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

    #[test]
    #[ignore = "requires dbus-run-session"]
    fn private_bus_reads_metadata_and_confirms_action() {
        let calls = Arc::new(AtomicUsize::new(0));
        let conn = zbus::blocking::connection::Builder::session()
            .expect("session bus")
            .name("org.mpris.MediaPlayer2.fixture")
            .expect("request name")
            .serve_at(
                MPRIS_PATH,
                FixturePlayer {
                    status: "Playing".to_owned(),
                    title: "Fixture Track".to_owned(),
                    artist: "Fixture Artist".to_owned(),
                    play_pause_calls: calls.clone(),
                },
            )
            .expect("serve fixture")
            .build()
            .expect("build fixture connection");

        let backend = DbusBackend;
        let players = players(&backend);
        assert!(
            players
                .iter()
                .any(|name| name == "org.mpris.MediaPlayer2.fixture"),
            "fixture player not listed: {players:?}"
        );

        let info = read(&backend, "org.mpris.MediaPlayer2.fixture").expect("player info");
        assert_eq!(info.title, "Fixture Track");
        assert_eq!(info.artist, "Fixture Artist");
        assert_eq!(info.album, "Album");
        assert_eq!(info.status, MediaStatus::Playing);

        action(
            &backend,
            "org.mpris.MediaPlayer2.fixture",
            MediaAction::PlayPause,
        )
        .expect("play pause action");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Keep the fixture connection alive until the end of the test.
        drop(conn);
    }
}
