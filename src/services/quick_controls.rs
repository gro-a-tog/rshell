//! Confirmed radio and power-profile controls for the system menu.

use std::{collections::HashMap, time::Duration};
use zbus::{
    blocking::{Connection, Proxy, connection::Builder, fdo::ObjectManagerProxy},
    proxy::CacheProperties,
    zvariant::OwnedValue,
};

const NM: &str = "org.freedesktop.NetworkManager";
const POWER: &str = "org.freedesktop.UPower.PowerProfiles";
const POWER_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";

#[derive(Default)]
pub struct State {
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub power: Option<String>,
    pub profiles: Vec<String>,
}

pub enum Action {
    Wifi(bool),
    Bluetooth(bool),
    Power(String),
}

fn proxy<'a>(
    bus: &Connection,
    destination: &'static str,
    path: &'a str,
    interface: &'static str,
) -> zbus::Result<Proxy<'a>> {
    zbus::blocking::proxy::Builder::new(bus)
        .destination(destination)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
}

fn wifi(bus: &Connection) -> zbus::Result<Proxy<'static>> {
    proxy(bus, NM, "/org/freedesktop/NetworkManager", NM)
}

fn power(bus: &Connection) -> zbus::Result<Proxy<'static>> {
    proxy(bus, POWER, POWER_PATH, POWER).or_else(|_| legacy_power(bus))
}

fn legacy_power(bus: &Connection) -> zbus::Result<Proxy<'static>> {
    proxy(
        bus,
        "net.hadess.PowerProfiles",
        "/net/hadess/PowerProfiles",
        "net.hadess.PowerProfiles",
    )
}

fn bluetooth_path(bus: &Connection) -> zbus::Result<String> {
    let objects = ObjectManagerProxy::builder(bus)
        .destination(BLUEZ)?
        .path("/")?
        .build()?
        .get_managed_objects()?;
    objects
        .into_iter()
        .filter(|(_, interfaces)| interfaces.contains_key(ADAPTER))
        .map(|(path, _)| path.to_string())
        .min()
        .ok_or_else(|| zbus::Error::Failure("Bluetooth adapter unavailable".into()))
}

fn read_profiles(proxy: &Proxy<'_>) -> Vec<String> {
    proxy
        .get_property::<Vec<HashMap<String, OwnedValue>>>("Profiles")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|mut profile| String::try_from(profile.remove("Profile")?).ok())
        .collect()
}

fn read(bus: &Connection) -> State {
    let wifi = wifi(bus).ok().and_then(|proxy| {
        let hardware = proxy.get_property::<bool>("WirelessHardwareEnabled").ok()?;
        hardware
            .then(|| proxy.get_property("WirelessEnabled").ok())
            .flatten()
    });
    let bluetooth = bluetooth_path(bus).ok().and_then(|path| {
        proxy(bus, BLUEZ, &path, ADAPTER)
            .ok()?
            .get_property("Powered")
            .ok()
    });
    let power = power(bus)
        .ok()
        .and_then(|proxy| {
            proxy
                .get_property::<String>("ActiveProfile")
                .ok()
                .map(|active| (active, proxy))
        })
        .or_else(|| {
            let proxy = legacy_power(bus).ok()?;
            Some((proxy.get_property("ActiveProfile").ok()?, proxy))
        });
    let (power, profiles) = match power {
        Some((active, proxy)) => (Some(active), read_profiles(&proxy)),
        None => (None, Vec::new()),
    };
    State {
        wifi,
        bluetooth,
        power,
        profiles,
    }
}

fn apply(bus: &Connection, action: Action) -> zbus::Result<()> {
    match action {
        Action::Wifi(enabled) => wifi(bus)?.set_property("WirelessEnabled", enabled)?,
        Action::Bluetooth(enabled) => {
            let path = bluetooth_path(bus)?;
            proxy(bus, BLUEZ, &path, ADAPTER)?.set_property("Powered", enabled)?;
        }
        Action::Power(profile) => {
            // Use the interface that actually reports a profile on this host.
            let modern = power(bus)?;
            let proxy = if modern.get_property::<String>("ActiveProfile").is_ok() {
                modern
            } else {
                legacy_power(bus)?
            };
            if !read_profiles(&proxy).contains(&profile) {
                return Err(zbus::Error::Failure("Power profile unavailable".into()));
            }
            proxy.set_property("ActiveProfile", profile)?;
        }
    }
    Ok(())
}

pub fn run(action: Option<Action>) -> Result<(State, Option<String>), String> {
    let bus = Builder::system()
        .and_then(|builder| builder.method_timeout(Duration::from_secs(2)).build())
        .map_err(|error| error.to_string())?;
    let error = action
        .and_then(|action| apply(&bus, action).err())
        .map(|error| error.to_string());
    Ok((read(&bus), error))
}
