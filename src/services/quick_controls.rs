//! Radio, power-profile, and session controls for the system menu.

use std::{collections::HashMap, time::Duration};
use zbus::{
    blocking::{Connection, Proxy, connection::Builder, fdo::ObjectManagerProxy},
    proxy::CacheProperties,
    zvariant::{OwnedObjectPath, OwnedValue},
};

use super::hyprland::{self, DispatchSyntax, SocketPaths};
use crate::Result;

const NM: &str = "org.freedesktop.NetworkManager";
const POWER: &str = "org.freedesktop.UPower.PowerProfiles";
const POWER_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";

#[derive(Default)]
pub struct State {
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub bluetooth_connected: Option<usize>,
    pub power: Option<String>,
    pub profiles: Vec<String>,
}

pub enum Action {
    RadioOrPower(RadioOrPower),
    Session(SessionAction),
}

pub enum RadioOrPower {
    Wifi(bool),
    Bluetooth(bool),
    Power(String),
}

pub enum SessionAction {
    Lock,
    LogOut,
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

fn bluetooth_objects(bus: &Connection) -> zbus::Result<zbus::fdo::ManagedObjects> {
    Ok(ObjectManagerProxy::builder(bus)
        .destination(BLUEZ)?
        .path("/")?
        .build()?
        .get_managed_objects()?)
}

fn bluetooth_path(objects: &zbus::fdo::ManagedObjects) -> zbus::Result<&OwnedObjectPath> {
    objects
        .iter()
        .filter(|(_, interfaces)| interfaces.contains_key(ADAPTER))
        .map(|(path, _)| path)
        .min_by_key(|path| path.as_str())
        .ok_or_else(|| zbus::Error::Failure("Bluetooth adapter unavailable".into()))
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn read_profiles(proxy: &Proxy<'_>) -> Vec<String> {
    proxy
        .get_property::<Vec<HashMap<String, OwnedValue>>>("Profiles")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|mut profile| String::try_from(profile.remove("Profile")?).ok())
        .collect()
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn read(bus: &Connection) -> State {
    let wifi = wifi(bus).ok().and_then(|proxy| {
        let hardware = proxy.get_property::<bool>("WirelessHardwareEnabled").ok()?;
        hardware
            .then(|| proxy.get_property("WirelessEnabled").ok())
            .flatten()
    });
    let bluetooth = bluetooth_objects(bus).ok();
    let adapter_path = bluetooth
        .as_ref()
        .and_then(|objects| bluetooth_path(objects).ok());
    let bluetooth_powered = adapter_path.and_then(|path| {
        proxy(bus, BLUEZ, path.as_str(), ADAPTER)
            .ok()?
            .get_property("Powered")
            .ok()
    });
    let bluetooth_connected = bluetooth.as_ref().zip(adapter_path).map(|(objects, path)| {
        objects
            .values()
            .filter_map(|interfaces| interfaces.get(DEVICE))
            .filter(|properties| {
                properties
                    .get("Connected")
                    .and_then(|value| bool::try_from(value).ok())
                    == Some(true)
                    && properties
                        .get("Adapter")
                        .and_then(|value| <&zbus::zvariant::ObjectPath<'_>>::try_from(value).ok())
                        == Some(&**path)
            })
            .count()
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
        bluetooth: bluetooth_powered,
        bluetooth_connected,
        power,
        profiles,
    }
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn apply(bus: &Connection, action: RadioOrPower) -> zbus::Result<()> {
    match action {
        RadioOrPower::Wifi(enabled) => wifi(bus)?.set_property("WirelessEnabled", enabled)?,
        RadioOrPower::Bluetooth(enabled) => {
            let objects = bluetooth_objects(bus)?;
            let path = bluetooth_path(&objects)?;
            proxy(bus, BLUEZ, path.as_str(), ADAPTER)?.set_property("Powered", enabled)?;
        }
        RadioOrPower::Power(profile) => {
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

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
pub fn run(action: Option<Action>) -> Result<(Option<State>, Option<crate::Error>)> {
    let action = match action {
        Some(Action::Session(action)) => return session_action(action).map(|()| (None, None)),
        Some(Action::RadioOrPower(action)) => Some(action),
        None => None,
    };
    let bus = Builder::system()
        .and_then(|builder| builder.method_timeout(Duration::from_secs(2)).build())?;
    let error = action
        .and_then(|action| apply(&bus, action).err())
        .map(crate::Error::from);
    Ok((Some(read(&bus)), error))
}

fn session_action(action: SessionAction) -> Result<()> {
    let paths = SocketPaths::from_env().ok_or("Hyprland session unavailable")?;
    let version = hyprland::compositor_version(&paths)?;
    let command = match (action, DispatchSyntax::from_version(&version)) {
        (SessionAction::Lock, DispatchSyntax::Lua) => "dispatch hl.dsp.exec_cmd(\"hyprlock\")",
        (SessionAction::Lock, DispatchSyntax::Legacy) => "dispatch exec hyprlock",
        (SessionAction::LogOut, DispatchSyntax::Lua) => "dispatch hl.dsp.exit()",
        (SessionAction::LogOut, DispatchSyntax::Legacy) => "dispatch exit",
    };
    let reply = hyprland::request(&paths, command)?;
    if reply.trim() == "ok" {
        Ok(())
    } else {
        Err(format!("Hyprland rejected the session action: {}", reply.trim()).into())
    }
}
