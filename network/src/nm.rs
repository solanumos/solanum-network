use std::collections::HashMap;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use solanum_common::bus::network::NetworkManager;
use solanum_common::bus::zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use solanum_common::bus::{Bus, Props, Watch};
use solanum_common::words::t;

const SERVICE: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRED_DEVICE: &str = "org.freedesktop.NetworkManager.Device.Wired";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const IP4: &str = "org.freedesktop.NetworkManager.IP4Config";
const IP6: &str = "org.freedesktop.NetworkManager.IP6Config";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const SAVED: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const NOWHERE: &str = "/";
const TICK: Duration = Duration::from_millis(250);
const ACTIVATED: u32 = 2;
const ENDING: u32 = 3;
const NEEDS_AUTH: u32 = 60;
const ASKED: Duration = Duration::from_secs(2);
const TELLING: Duration = Duration::from_secs(1);
const SHARES: u32 = 0x40;
const CHECKING: Duration = Duration::from_secs(20);
pub const WIRED: u32 = 1;
pub const WIFI: u32 = 2;

pub type Section = HashMap<String, OwnedValue>;
pub type Settings = HashMap<String, Section>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    Stopped,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Wrong,
    Refused,
    NoPassword,
    Silent,
    Other,
}

pub struct Nm {
    bus: Bus,
}

#[derive(Debug)]
pub struct Saved {
    path: String,
    settings: Settings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Active {
    path: String,
    pub uuid: String,
    pub on: bool,
    pub devices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    path: String,
    pub name: String,
    pub kind: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    pub speed: u32,
    pub hardware: String,
    pub addresses: Vec<String>,
    pub modern: Vec<String>,
    pub router: String,
    pub names: Vec<String>,
}

impl From<u32> for Ending {
    fn from(reason: u32) -> Ending {
        match reason {
            6 | 7 => Ending::Silent,
            9 => Ending::NoPassword,
            10 => Ending::Refused,
            _ => Ending::Other,
        }
    }
}

impl From<String> for Trouble {
    fn from(why: String) -> Trouble {
        Trouble::Failed(why)
    }
}

fn why(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => t("NetworkManager isn't running", &[]),
        io::ErrorKind::PermissionDenied => {
            t("NetworkManager didn't allow it, so nothing changed", &[])
        }
        _ => {
            let said = error.to_string();
            let said = said
                .split_once(": ")
                .map_or(said.as_str(), |(_, rest)| rest);
            t("NetworkManager refused: %s", &[&said])
        }
    }
}

fn ending(watch: &mut Watch, active: &str) -> Ending {
    let until = Instant::now() + TELLING;
    while Instant::now() < until {
        let Ok(Some(signal)) = watch.wait(TICK) else {
            break;
        };
        if signal.path != active || signal.member != "StateChanged" {
            continue;
        }
        match signal.message.body().deserialize::<(u32, u32)>() {
            Ok((state, reason)) if state >= ENDING => return reason.into(),
            _ => {}
        }
    }
    Ending::Other
}

fn object(text: &str) -> Result<ObjectPath<'_>, String> {
    ObjectPath::try_from(text).map_err(|error| format!("{text}: {error}"))
}

pub fn owned<'v>(value: impl Into<Value<'v>>) -> Option<OwnedValue> {
    OwnedValue::try_from(value.into()).ok()
}

pub fn copied(settings: &Settings) -> Settings {
    let section = |section: &Section| {
        let each =
            |(key, value): (&String, &OwnedValue)| Some((key.clone(), value.try_clone().ok()?));
        section.iter().filter_map(each).collect()
    };
    settings
        .iter()
        .map(|(name, values)| (name.clone(), section(values)))
        .collect()
}

pub fn put(settings: &mut Settings, section: &str, key: &str, value: Option<OwnedValue>) {
    let values = settings.entry(section.to_string()).or_default();
    match value {
        Some(value) => values.insert(key.to_string(), value),
        None => values.remove(key),
    };
}

fn listed(props: &Props, key: &str, part: &str) -> Vec<Section> {
    let value = props.get(key).and_then(|value| value.try_clone().ok());
    let list: Vec<Section> = value
        .and_then(|value| Vec::<Section>::try_from(value).ok())
        .unwrap_or_default();
    list.into_iter()
        .filter(|one| one.contains_key(part))
        .collect()
}

fn word(section: &Section, key: &str) -> String {
    let value = section.get(key).and_then(|value| value.try_clone().ok());
    value
        .and_then(|value| String::try_from(value).ok())
        .unwrap_or_default()
}

fn prefixed(section: &Section) -> String {
    let value = section
        .get("prefix")
        .and_then(|value| value.try_clone().ok());
    let prefix = value.and_then(|value| u32::try_from(value).ok());
    let address = word(section, "address");
    prefix.map_or(address.clone(), |prefix| format!("{address}/{prefix}"))
}

impl Saved {
    pub fn value<T: TryFrom<OwnedValue>>(&self, section: &str, key: &str) -> Option<T> {
        let value = self.settings.get(section)?.get(key)?.try_clone().ok()?;
        T::try_from(value).ok()
    }

    pub fn text(&self, section: &str, key: &str) -> String {
        self.value(section, key).unwrap_or_default()
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn words(&self, section: &str, key: &str) -> Vec<String> {
        self.value(section, key).unwrap_or_default()
    }

    pub fn address(&self) -> String {
        let all: Vec<Section> = self.value("ipv4", "address-data").unwrap_or_default();
        all.first().map(prefixed).unwrap_or_default()
    }

    pub fn name(&self) -> String {
        self.text("connection", "id")
    }

    pub fn uuid(&self) -> String {
        self.text("connection", "uuid")
    }

    pub fn kind(&self) -> String {
        self.text("connection", "type")
    }

    pub fn automatic(&self) -> bool {
        self.value("connection", "autoconnect").unwrap_or(true)
    }

    pub fn ssid(&self) -> String {
        let bytes: Vec<u8> = self.value("802-11-wireless", "ssid").unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl Nm {
    pub fn open() -> Result<Nm, String> {
        let bus = Bus::system().map_err(|error| why(&error))?;
        Ok(Nm { bus })
    }

    pub fn saved(&self) -> Result<Vec<Saved>, String> {
        let paths: Vec<OwnedObjectPath> = self
            .bus
            .call(SERVICE, SETTINGS_PATH, SETTINGS, "ListConnections", &())
            .map_err(|error| why(&error))?;
        let read = |path: OwnedObjectPath| {
            let path = path.to_string();
            let settings = self
                .bus
                .call(SERVICE, &path, SAVED, "GetSettings", &())
                .ok()?;
            Some(Saved { path, settings })
        };
        Ok(paths.into_iter().filter_map(read).collect())
    }

    pub fn add(&self, settings: &Settings) -> Result<(), String> {
        let _: OwnedObjectPath = self
            .bus
            .asking()
            .call(
                SERVICE,
                SETTINGS_PATH,
                SETTINGS,
                "AddConnection",
                &(settings,),
            )
            .map_err(|error| why(&error))?;
        Ok(())
    }

    pub fn edit(&self, saved: &Saved, edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let mut settings = copied(&saved.settings);
        edit(&mut settings);
        self.bus
            .asking()
            .call(SERVICE, &saved.path, SAVED, "Update", &(settings,))
            .map_err(|error| why(&error))
    }

    pub fn change(
        &self,
        saved: &Saved,
        section: &str,
        key: &str,
        value: Option<OwnedValue>,
    ) -> Result<(), String> {
        self.edit(saved, |settings| put(settings, section, key, value))
    }

    pub fn secret(&self, saved: &Saved, section: &str, key: &str) -> Option<String> {
        let found: Settings = self
            .bus
            .asking()
            .call(SERVICE, &saved.path, SAVED, "GetSecrets", &(section,))
            .ok()?;
        let value = found.get(section)?.get(key)?.try_clone().ok()?;
        String::try_from(value).ok().filter(|text| !text.is_empty())
    }

    pub fn delete(&self, saved: &Saved) -> Result<(), String> {
        self.bus
            .asking()
            .call(SERVICE, &saved.path, SAVED, "Delete", &())
            .map_err(|error| why(&error))
    }

    fn device_name(&self, path: &str) -> Option<String> {
        self.bus.property(SERVICE, path, DEVICE, "Interface").ok()
    }

    pub fn devices(&self) -> Result<Vec<Device>, String> {
        let paths: Vec<OwnedObjectPath> = self
            .bus
            .call(SERVICE, PATH, SERVICE, "GetDevices", &())
            .map_err(|error| why(&error))?;
        let read = |path: OwnedObjectPath| {
            let path = path.to_string();
            Some(Device {
                name: self.device_name(&path)?,
                kind: self
                    .bus
                    .property(SERVICE, &path, DEVICE, "DeviceType")
                    .ok()?,
                path,
            })
        };
        Ok(paths.into_iter().filter_map(read).collect())
    }

    pub fn shares(&self, device: &Device) -> bool {
        let can: io::Result<u32> =
            self.bus
                .property(SERVICE, &device.path, WIRELESS, "WirelessCapabilities");
        can.is_ok_and(|can| can & SHARES != 0)
    }

    fn state(&self, active: &str) -> io::Result<u32> {
        self.bus.property(SERVICE, active, ACTIVE, "State")
    }

    pub fn actives(&self) -> Result<Vec<Active>, String> {
        let paths: Vec<OwnedObjectPath> = self
            .bus
            .property(SERVICE, PATH, SERVICE, "ActiveConnections")
            .map_err(|error| why(&error))?;
        let read = |path: OwnedObjectPath| {
            let path = path.to_string();
            let devices: Vec<OwnedObjectPath> =
                self.bus.property(SERVICE, &path, ACTIVE, "Devices").ok()?;
            let names = devices.iter().filter_map(|one| self.device_name(one));
            Some(Active {
                uuid: self.bus.property(SERVICE, &path, ACTIVE, "Uuid").ok()?,
                on: self.state(&path).ok()? == ACTIVATED,
                devices: names.collect(),
                path,
            })
        };
        Ok(paths.into_iter().filter_map(read).collect())
    }

    pub fn active(&self, saved: &Saved) -> Result<Option<Active>, String> {
        let uuid = saved.uuid();
        Ok(self.actives()?.into_iter().find(|one| one.uuid == uuid))
    }

    pub fn wifi_on(&self) -> bool {
        self.flag("WirelessEnabled")
    }

    pub fn flag(&self, name: &str) -> bool {
        let on = self.bus.property(SERVICE, PATH, SERVICE, name);
        on.unwrap_or(false)
    }

    pub fn way_out(&self) -> bool {
        let main: io::Result<OwnedObjectPath> =
            self.bus
                .property(SERVICE, PATH, SERVICE, "PrimaryConnection");
        main.map_or(true, |main| main.as_str() != NOWHERE)
    }

    pub fn connectivity(&self) -> u32 {
        let found = self.bus.within(CHECKING);
        found
            .call(SERVICE, PATH, SERVICE, "CheckConnectivity", &())
            .unwrap_or(0)
    }

    pub fn manager(&self) -> NetworkManager {
        NetworkManager::new(&self.bus)
    }

    fn config(&self, device: &Device, key: &str, interface: &str) -> Props {
        let place: Result<OwnedObjectPath, _> =
            self.bus.property(SERVICE, &device.path, DEVICE, key);
        let place = place.map(|place| place.to_string()).unwrap_or_default();
        match place.as_str() {
            "" | NOWHERE => Props::new(),
            _ => self
                .bus
                .properties(SERVICE, &place, interface)
                .unwrap_or_default(),
        }
    }

    pub fn reach(&self, device: &Device) -> Reach {
        let speed = match device.kind {
            WIFI => self
                .bus
                .property(SERVICE, &device.path, WIRELESS, "Bitrate"),
            _ => self
                .bus
                .property(SERVICE, &device.path, WIRED_DEVICE, "Speed"),
        };
        let speed: u32 = speed.unwrap_or(0);
        let hardware = self
            .bus
            .property(SERVICE, &device.path, DEVICE, "HwAddress");
        let old = self.config(device, "Ip4Config", IP4);
        let modern = self.config(device, "Ip6Config", IP6);
        let words = |list: Vec<Section>| list.iter().map(|one| word(one, "address")).collect();
        Reach {
            speed: match device.kind {
                WIFI => speed / 1000,
                _ => speed,
            },
            hardware: hardware.unwrap_or_default(),
            addresses: listed(&old, "AddressData", "address")
                .iter()
                .map(prefixed)
                .collect(),
            modern: listed(&modern, "AddressData", "address")
                .iter()
                .map(prefixed)
                .collect(),
            router: word(&old, "Gateway"),
            names: words(listed(&old, "NameserverData", "address")),
        }
    }

    pub fn device(&self, name: &str) -> Result<Option<Device>, String> {
        Ok(self.devices()?.into_iter().find(|one| one.name == name))
    }

    pub fn start(&self, saved: &Saved, device: Option<&Device>) -> Result<String, String> {
        let device = device.map_or(NOWHERE, |device| device.path.as_str());
        let places = (object(&saved.path)?, object(device)?, object(NOWHERE)?);
        let active: OwnedObjectPath = self
            .bus
            .asking()
            .call(SERVICE, PATH, SERVICE, "ActivateConnection", &places)
            .map_err(|error| why(&error))?;
        Ok(active.to_string())
    }

    pub fn up(
        &self,
        saved: &Saved,
        device: Option<&Device>,
        limit: Duration,
        given: bool,
        failed: impl Fn(Ending) -> String,
        stopped: impl Fn() -> bool,
    ) -> Result<(), Trouble> {
        let mut watch = self.bus.watch(SERVICE).map_err(|error| why(&error))?;
        let active = self.start(saved, device)?;
        let until = Instant::now() + limit;
        let mut asked = None;
        loop {
            match self.state(&active) {
                Ok(ACTIVATED) => return Ok(()),
                Ok(0..ENDING) => {}
                _ => return Err(Trouble::Failed(failed(ending(&mut watch, &active)))),
            }
            let now = Instant::now();
            asked = match given && device.is_some_and(|device| self.asks(device)) {
                true => asked.or(Some(now)),
                false => None,
            };
            let ending = match asked {
                Some(since) if now >= since + ASKED => Some(Ending::Wrong),
                _ => (now >= until).then_some(Ending::Silent),
            };
            if ending.is_some() || stopped() {
                let _ = self.end(&active);
                return Err(match ending {
                    Some(ending) => Trouble::Failed(failed(ending)),
                    None => Trouble::Stopped,
                });
            }
            thread::sleep(TICK);
        }
    }

    fn asks(&self, device: &Device) -> bool {
        let state: io::Result<u32> = self.bus.property(SERVICE, &device.path, DEVICE, "State");
        state.is_ok_and(|state| state == NEEDS_AUTH)
    }

    fn end(&self, active: &str) -> Result<(), String> {
        self.bus
            .asking()
            .call(
                SERVICE,
                PATH,
                SERVICE,
                "DeactivateConnection",
                &(object(active)?,),
            )
            .map_err(|error| why(&error))
    }

    pub fn down(&self, active: &Active) -> Result<(), String> {
        self.end(&active.path)
    }

    pub fn reapply(&self, name: &str) -> Result<(), String> {
        let device = self.device(name)?;
        let device = device.ok_or_else(|| t("%s isn't there any more", &[&name]))?;
        let same = Settings::new();
        self.bus
            .asking()
            .call(
                SERVICE,
                &device.path,
                DEVICE,
                "Reapply",
                &(same, 0_u64, 0_u32),
            )
            .map_err(|error| why(&error))
    }
}
