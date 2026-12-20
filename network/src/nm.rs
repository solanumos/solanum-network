use std::collections::HashMap;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use solanum_common::bus::Bus;
use solanum_common::bus::zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use solanum_common::words::t;

const SERVICE: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const SAVED: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const NOWHERE: &str = "/";
const TICK: Duration = Duration::from_millis(250);
const ACTIVATED: u32 = 2;
const ENDING: u32 = 3;
const SHARES: u32 = 0x40;
pub const WIRED: u32 = 1;
pub const WIFI: u32 = 2;

pub type Section = HashMap<String, OwnedValue>;
pub type Settings = HashMap<String, Section>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    Stopped,
    Failed(String),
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

fn object(text: &str) -> Result<ObjectPath<'_>, String> {
    ObjectPath::try_from(text).map_err(|error| format!("{text}: {error}"))
}

pub fn owned<'v>(value: impl Into<Value<'v>>) -> Option<OwnedValue> {
    OwnedValue::try_from(value.into()).ok()
}

fn copied(settings: &Settings) -> Settings {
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

impl Saved {
    fn value<T: TryFrom<OwnedValue>>(&self, section: &str, key: &str) -> Option<T> {
        let value = self.settings.get(section)?.get(key)?.try_clone().ok()?;
        T::try_from(value).ok()
    }

    pub fn text(&self, section: &str, key: &str) -> String {
        self.value(section, key).unwrap_or_default()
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

    pub fn change(
        &self,
        saved: &Saved,
        section: &str,
        key: &str,
        value: Option<OwnedValue>,
    ) -> Result<(), String> {
        let mut settings = copied(&saved.settings);
        let values = settings.entry(section.to_string()).or_default();
        match value {
            Some(value) => values.insert(key.to_string(), value),
            None => values.remove(key),
        };
        self.bus
            .asking()
            .call(SERVICE, &saved.path, SAVED, "Update", &(settings,))
            .map_err(|error| why(&error))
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
        let on = self.bus.property(SERVICE, PATH, SERVICE, "WirelessEnabled");
        on.unwrap_or(false)
    }

    pub fn up(
        &self,
        saved: &Saved,
        device: Option<&Device>,
        limit: Duration,
        stopped: impl Fn() -> bool,
    ) -> Result<(), Trouble> {
        let device = device.map_or(NOWHERE, |device| device.path.as_str());
        let places = (object(&saved.path)?, object(device)?, object(NOWHERE)?);
        let active: OwnedObjectPath = self
            .bus
            .asking()
            .call(SERVICE, PATH, SERVICE, "ActivateConnection", &places)
            .map_err(|error| why(&error))?;
        let until = Instant::now() + limit;
        loop {
            match self.state(&active) {
                Ok(ACTIVATED) => return Ok(()),
                Ok(0..ENDING) => {}
                _ => return Err(t("%s didn't start", &[&saved.name()]).into()),
            }
            let late = Instant::now() >= until;
            if late || stopped() {
                let _ = self.end(&active);
                return Err(match late {
                    true => t("%s didn't start in time", &[&saved.name()]).into(),
                    false => Trouble::Stopped,
                });
            }
            thread::sleep(TICK);
        }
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
        let device = self.devices()?.into_iter().find(|one| one.name == name);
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
