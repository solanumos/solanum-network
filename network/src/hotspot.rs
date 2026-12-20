use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::time::Duration;

use qrcode::{Color, EcLevel, QrCode};
use solanum_common::bus::zbus::zvariant::OwnedValue;
use solanum_common::run::Limit;
use solanum_common::words::t;

use crate::nm::{Active, Device, Nm, Saved, Settings, Trouble, WIFI, owned};

const PROFILE: &str = "Hotspot";
const WIRELESS: &str = "802-11-wireless";
const SECURITY: &str = "802-11-wireless-security";
const FALLBACK: &str = "SolanumOS";
const LETTERS: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
const FAIR: u8 = 248;
const MADE: usize = 12;
const LIMIT: Duration = Duration::from_secs(40);
const ASKING: u64 = 5;
const TOOLS: &str = "/usr/sbin";
const ARP: &str = "/proc/net/arp";
const HOST: &str = "/proc/sys/kernel/hostname";
const FRESH_ID: &str = "/proc/sys/kernel/random/uuid";
const BANDS: [(&str, &str); 3] = [("auto", ""), ("2.4", "bg"), ("5", "a")];
const QUIET: usize = 2;

type Part<'a> = (&'a str, Vec<(&'a str, Option<OwnedValue>)>);

pub struct Hotspot {
    nm: Nm,
    device: Option<Device>,
    saved: Option<Saved>,
    active: Option<Active>,
}

fn name_fits(name: &str) -> bool {
    (1..=32).contains(&name.len()) && !name.contains(char::is_control) && name.trim() == name
}

pub fn password_fits(password: &str) -> Result<(), String> {
    let plain = password.bytes().all(|byte| (b' '..=b'~').contains(&byte));
    let fits = (8..=63).contains(&password.len()) && plain && password.trim() == password;
    fits.then_some(()).ok_or_else(|| {
        t(
            "The hotspot's password takes 8 to 63 English letters, digits and signs, with no space at either end",
            &[],
        )
    })
}

fn host() -> String {
    let name = fs::read_to_string(HOST).unwrap_or_default();
    let name = name.trim();
    let name = if name_fits(name) { name } else { FALLBACK };
    name.to_string()
}

fn random_password() -> io::Result<String> {
    let mut source = File::open("/dev/urandom")?;
    let mut made = String::new();
    let mut byte = [0; 1];
    while made.len() < MADE {
        source.read_exact(&mut byte)?;
        if byte[0] < FAIR {
            made.push(char::from(LETTERS[usize::from(byte[0]) % LETTERS.len()]));
        }
    }
    Ok(made)
}

fn stations(device: &str) -> Option<usize> {
    let path = format!("{}:{TOOLS}", env::var("PATH").unwrap_or_default());
    let output = Limit::secs(ASKING)
        .env("PATH", path)
        .capture("iw", &["dev", device, "station", "dump"])
        .ok()?;
    let text = output.text();
    let heads = text.lines().filter(|line| line.starts_with("Station "));
    output.ok().then(|| heads.count())
}

fn neighbours(device: &str) -> usize {
    let table = fs::read_to_string(ARP).unwrap_or_default();
    let here = |line: &&str| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        fields.get(2) == Some(&"0x2") && fields.last() == Some(&device)
    };
    table.lines().filter(here).count()
}

fn escaped(text: &str) -> String {
    let mut out = String::new();
    for letter in text.chars() {
        if matches!(letter, '\\' | ';' | ',' | ':' | '"') {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

fn profile(name: &str, password: &str) -> Result<Settings, String> {
    let id = fs::read_to_string(FRESH_ID).map_err(|error| format!("{FRESH_ID}: {error}"))?;
    let list = |word: &str| owned(vec![word.to_string()]);
    let parts: [Part; 5] = [
        (
            "connection",
            vec![
                ("id", owned(PROFILE)),
                ("uuid", owned(id.trim())),
                ("type", owned(WIRELESS)),
                ("autoconnect", owned(false)),
            ],
        ),
        (
            WIRELESS,
            vec![
                ("ssid", owned(name.as_bytes().to_vec())),
                ("mode", owned("ap")),
            ],
        ),
        (
            SECURITY,
            vec![
                ("key-mgmt", owned("wpa-psk")),
                ("psk", owned(password)),
                ("proto", list("rsn")),
                ("pairwise", list("ccmp")),
                ("group", list("ccmp")),
            ],
        ),
        ("ipv4", vec![("method", owned("shared"))]),
        ("ipv6", vec![("method", owned("ignore"))]),
    ];
    let mut settings = Settings::new();
    for (section, values) in parts {
        let mut kept = HashMap::new();
        for (key, value) in values {
            let value = value.ok_or_else(|| format!("{section}.{key} can't be sent"))?;
            kept.insert(key.to_string(), value);
        }
        settings.insert(section.to_string(), kept);
    }
    Ok(settings)
}

impl Hotspot {
    pub fn open() -> Result<Hotspot, String> {
        let nm = Nm::open()?;
        let device = nm.devices()?.into_iter().find(|one| one.kind == WIFI);
        let mut hotspot = Hotspot {
            nm,
            device,
            saved: None,
            active: None,
        };
        hotspot.read()?;
        Ok(hotspot)
    }

    fn read(&mut self) -> Result<(), String> {
        let mut all = self.nm.saved()?.into_iter();
        self.saved = all.find(|one| one.name() == PROFILE);
        self.active = match &self.saved {
            Some(saved) if saved.text(WIRELESS, "mode") != "ap" => {
                return Err(t(
                    "A connection named %s is saved already, and it isn't a hotspot: rename it first",
                    &[&PROFILE],
                ));
            }
            Some(saved) => self.nm.active(saved)?,
            None => None,
        };
        Ok(())
    }

    pub fn adapter(&self) -> Result<&Device, String> {
        let device = self
            .device
            .as_ref()
            .ok_or_else(|| t("This computer has no Wi-Fi to share with", &[]))?;
        match self.nm.shares(device) {
            true => Ok(device),
            false => Err(t("This Wi-Fi adapter can't be a hotspot", &[])),
        }
    }

    pub fn on(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.on)
    }

    pub fn set_up(&self) -> bool {
        self.saved.is_some()
    }

    pub fn name(&self) -> String {
        self.saved.as_ref().map_or_else(host, Saved::ssid)
    }

    pub fn band(&self) -> &'static str {
        let kept = self.saved.as_ref();
        let kept = kept.map_or(String::new(), |saved| saved.text(WIRELESS, "band"));
        let found = BANDS.iter().find(|(_, word)| *word == kept);
        found.map_or(BANDS[0].0, |(name, _)| name)
    }

    pub fn password(&self) -> Option<String> {
        self.nm.secret(self.saved.as_ref()?, SECURITY, "psk")
    }

    pub fn joined(&self) -> usize {
        let active = self.active.as_ref().filter(|active| active.on);
        let device = active.and_then(|active| active.devices.first());
        device.map_or(0, |device| {
            stations(device).unwrap_or_else(|| neighbours(device))
        })
    }

    fn ready(&mut self) -> Result<(), String> {
        self.adapter()?;
        if self.saved.is_some() {
            return Ok(());
        }
        let password = random_password().map_err(|error| error.to_string())?;
        self.nm.add(&profile(&host(), &password)?)?;
        self.read()
    }

    fn start(&mut self, stopped: impl Fn() -> bool) -> Result<(), Trouble> {
        if !self.nm.wifi_on() {
            let off = "Wi-Fi is off: turn it on to share this computer's connection";
            return Err(t(off, &[]).into());
        }
        let device = self.adapter()?.clone();
        if let Some(saved) = &self.saved {
            self.nm.up(saved, Some(&device), LIMIT, stopped)?;
        }
        Ok(self.read()?)
    }

    pub fn turn(&mut self, on: bool, stopped: impl Fn() -> bool) -> Result<(), Trouble> {
        if !on {
            if let Some(active) = &self.active {
                self.nm.down(active)?;
            }
            return Ok(());
        }
        self.ready()?;
        match self.on() {
            true => Ok(()),
            false => self.start(stopped),
        }
    }

    fn keep(&mut self, section: &str, key: &str, value: Option<OwnedValue>) -> Result<(), Trouble> {
        self.ready()?;
        if let Some(saved) = &self.saved {
            self.nm.change(saved, section, key, value)?;
        }
        let on = self.on();
        self.read()?;
        match on {
            true => self.start(|| false),
            false => Ok(()),
        }
    }

    pub fn set_name(&mut self, name: &str) -> Result<(), Trouble> {
        if !name_fits(name) {
            let rule =
                "The hotspot's name takes 1 to 32 bytes on one line, with no space at either end";
            return Err(t(rule, &[]).into());
        }
        self.keep(WIRELESS, "ssid", owned(name.as_bytes().to_vec()))
    }

    pub fn set_password(&mut self, password: &str) -> Result<(), Trouble> {
        password_fits(password)?;
        self.keep(SECURITY, "psk", owned(password))
    }

    pub fn set_band(&mut self, band: &str) -> Result<(), Trouble> {
        let found = BANDS.iter().find(|(name, _)| *name == band);
        let Some((_, word)) = found else {
            return Err(t("The hotspot's band is auto, 2.4 or 5", &[]).into());
        };
        let value = match word.is_empty() {
            true => None,
            false => owned(*word),
        };
        self.keep(WIRELESS, "band", value)
    }

    pub fn code(&self) -> Result<Vec<Vec<bool>>, String> {
        let password = self.password();
        let password = password.ok_or_else(|| t("The hotspot has no password yet", &[]))?;
        let (name, password) = (escaped(&self.name()), escaped(&password));
        let text = format!("WIFI:T:WPA;S:{name};P:{password};;");
        let code = QrCode::with_error_correction_level(text, EcLevel::L)
            .map_err(|error| error.to_string())?;
        let dark = |colour: &Color| *colour == Color::Dark;
        let colours = code.to_colors();
        let rows = colours.chunks(code.width());
        Ok(rows.map(|row| row.iter().map(dark).collect()).collect())
    }
}

pub fn halves(code: &[Vec<bool>]) -> Vec<String> {
    let size = code.len() + 2 * QUIET;
    let light = |x: usize, y: usize| {
        let row = y.checked_sub(QUIET).and_then(|y| code.get(y));
        let dark = row
            .zip(x.checked_sub(QUIET))
            .and_then(|(row, x)| row.get(x));
        !dark.copied().unwrap_or(false)
    };
    let cell = |x: usize, y: usize| match (light(x, y), light(x, y + 1)) {
        (true, true) => '█',
        (true, false) => '▀',
        (false, true) => '▄',
        (false, false) => ' ',
    };
    (0..size)
        .step_by(2)
        .map(|y| (0..size).map(|x| cell(x, y)).collect())
        .collect()
}
