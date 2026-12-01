//! Read-only NetworkManager status for the system bar.

use std::{thread, time::Duration};
use zbus::{
    blocking::{Connection, Proxy, connection::Builder},
    proxy::CacheProperties,
    zvariant::OwnedObjectPath,
};

const SERVICE: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const REFRESH: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum NetworkStatus {
    #[default]
    Unavailable,
    Disconnected,
    Connecting,
    LocalOnly,
    Connected {
        name: String,
        kind: ConnectionKind,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConnectionKind {
    Wifi(Option<u8>),
    Ethernet,
    Other,
}

fn proxy<'a>(
    connection: &Connection,
    path: &'a str,
    interface: &'static str,
) -> zbus::Result<Proxy<'a>> {
    zbus::blocking::proxy::Builder::new(connection)
        .destination(SERVICE)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn read(connection: &Connection) -> zbus::Result<NetworkStatus> {
    let manager = proxy(connection, ROOT, SERVICE)?;
    let primary: OwnedObjectPath = manager.get_property("PrimaryConnection")?;
    if primary.as_str() == "/" {
        return Ok(match manager.get_property::<u32>("State")? {
            40 => NetworkStatus::Connecting,
            50..=70 => NetworkStatus::LocalOnly,
            _ => NetworkStatus::Disconnected,
        });
    }

    let active = proxy(
        connection,
        primary.as_str(),
        "org.freedesktop.NetworkManager.Connection.Active",
    )?;
    let name = active.get_property("Id")?;
    let connection_type: String = active.get_property("Type")?;
    let kind = match connection_type.as_str() {
        "802-11-wireless" => ConnectionKind::Wifi(wifi_strength(connection, &active).ok()),
        "802-3-ethernet" => ConnectionKind::Ethernet,
        _ => ConnectionKind::Other,
    };
    Ok(NetworkStatus::Connected { name, kind })
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn wifi_strength(connection: &Connection, active: &Proxy<'_>) -> zbus::Result<u8> {
    let devices: Vec<OwnedObjectPath> = active.get_property("Devices")?;
    let Some(device) = devices.first() else {
        return Err(zbus::Error::Failure("Wi-Fi device unavailable".to_owned()));
    };
    let access_point: OwnedObjectPath = proxy(
        connection,
        device.as_str(),
        "org.freedesktop.NetworkManager.Device.Wireless",
    )?
    .get_property("ActiveAccessPoint")?;
    proxy(
        connection,
        access_point.as_str(),
        "org.freedesktop.NetworkManager.AccessPoint",
    )?
    .get_property::<u8>("Strength")
    .map(|strength| strength.min(100))
}

/// Watch the network status. Fails when the OS refuses the watcher thread.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
pub fn watch() -> crate::Result<async_channel::Receiver<NetworkStatus>> {
    let (tx, rx) = async_channel::bounded(1);
    thread::Builder::new()
        .name(crate::services::thread_name::NETWORK.into())
        .spawn(move || {
            let mut connection = None;
            let mut previous = NetworkStatus::Unavailable;
            while !tx.is_closed() {
                if connection.is_none() {
                    connection = Builder::system()
                        .and_then(|builder| builder.method_timeout(Duration::from_secs(1)).build())
                        .ok();
                }
                let status = match connection.as_ref().map(read) {
                    Some(Ok(status)) => status,
                    _ => {
                        connection = None;
                        NetworkStatus::Unavailable
                    }
                };
                if status != previous {
                    previous = status.clone();
                    if tx.send_blocking(status).is_err() {
                        break;
                    }
                }
                thread::sleep(REFRESH);
            }
        })?;
    Ok(rx)
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
    fn test_services_network_read_primary_wifi_and_active_access_point_on_private_bus() -> Result<()>
    {
        // -- Setup & Fixtures
        let _service = Builder::session()?
            .name(SERVICE)?
            .serve_at(ROOT, Manager)?
            .serve_at(ACTIVE, ActiveConnection)?
            .serve_at(DEVICE, Device)?
            .serve_at(ACCESS_POINT, AccessPoint)?
            .build()?;
        let client = Connection::session()?;

        // -- Exec
        let status = read(&client)?;

        // -- Check
        assert_eq!(
            status,
            NetworkStatus::Connected {
                name: "Fixture Wi-Fi".to_owned(),
                kind: ConnectionKind::Wifi(Some(61)),
            }
        );

        Ok(())
    }

    // -- Test Support

    const ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";
    const DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/1";
    const ACCESS_POINT: &str = "/org/freedesktop/NetworkManager/AccessPoint/1";

    struct Manager;

    #[zbus::interface(name = "org.freedesktop.NetworkManager")]
    impl Manager {
        #[zbus(property)]
        fn primary_connection(&self) -> zbus::fdo::Result<OwnedObjectPath> {
            Ok(OwnedObjectPath::try_from(ACTIVE).map_err(zbus::Error::from)?)
        }
    }

    struct ActiveConnection;

    #[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
    impl ActiveConnection {
        #[zbus(property)]
        fn id(&self) -> &str {
            "Fixture Wi-Fi"
        }

        #[zbus(property, name = "Type")]
        fn connection_type(&self) -> &str {
            "802-11-wireless"
        }

        #[zbus(property)]
        fn devices(&self) -> zbus::fdo::Result<Vec<OwnedObjectPath>> {
            Ok(vec![
                OwnedObjectPath::try_from(DEVICE).map_err(zbus::Error::from)?,
            ])
        }
    }

    struct Device;

    #[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
    impl Device {
        #[zbus(property)]
        fn active_access_point(&self) -> zbus::fdo::Result<OwnedObjectPath> {
            Ok(OwnedObjectPath::try_from(ACCESS_POINT).map_err(zbus::Error::from)?)
        }
    }

    struct AccessPoint;

    #[zbus::interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
    impl AccessPoint {
        #[zbus(property)]
        fn strength(&self) -> u8 {
            61
        }
    }
}

// endregion: --- Tests
