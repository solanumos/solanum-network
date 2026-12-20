use std::fmt::Write;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, absolute};

use serde_json::{Value, json};
use solanum_common::bus::Bus;
use solanum_common::words::t;

const PROGRAM: &str = "/usr/bin/kdeconnect-cli";
const SERVICE: &str = "org.kde.kdeconnect";
const PATH: &str = "/modules/kdeconnect";
const DAEMON: &str = "org.kde.kdeconnect.daemon";
const DEVICE: &str = "org.kde.kdeconnect.device";
const CLIPBOARD: &str = "kdeconnect_clipboard";
const LONGEST: usize = 64;

pub struct Phones {
    bus: Bus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub paired: bool,
    pub reachable: bool,
    pub asked: bool,
    pub asking: bool,
    pub key: String,
    pub battery: Option<u8>,
    pub charging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Ring,
    Clipboard,
    Pair,
    Accept,
    Cancel,
    Unpair,
}

fn place(id: &str, part: &str) -> Result<String, String> {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    match !id.is_empty() && id.len() <= LONGEST && id.bytes().all(plain) {
        true => Ok(format!("{PATH}/devices/{id}{part}")),
        false => Err(t("There's no phone %s", &[&id])),
    }
}

fn address(file: &Path) -> io::Result<String> {
    let mut link = String::from("file://");
    for byte in absolute(file)?.as_os_str().as_bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                link.push(char::from(*byte));
            }
            _ => {
                let _ = write!(link, "%{byte:02X}");
            }
        }
    }
    Ok(link)
}

impl Act {
    pub fn named(word: &str) -> Option<Act> {
        Some(match word {
            "ring" => Act::Ring,
            "clipboard" => Act::Clipboard,
            "pair" => Act::Pair,
            "accept" => Act::Accept,
            "cancel" => Act::Cancel,
            "unpair" => Act::Unpair,
            _ => return None,
        })
    }

    fn call(self) -> (&'static str, &'static str) {
        match self {
            Act::Ring => ("/findmyphone", "ring"),
            Act::Clipboard => ("/clipboard", "sendClipboard"),
            Act::Pair => ("", "requestPairing"),
            Act::Accept => ("", "acceptPairing"),
            Act::Cancel => ("", "cancelPairing"),
            Act::Unpair => ("", "unpair"),
        }
    }
}

impl Phone {
    pub fn json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "kind": self.kind,
            "paired": self.paired,
            "reachable": self.reachable,
            "asked": self.asked,
            "asking": self.asking,
            "key": self.key,
            "battery": self.battery,
            "charging": self.charging,
        })
    }
}

pub fn installed() -> bool {
    Path::new(PROGRAM).exists()
}

impl Phones {
    pub fn open() -> Result<Phones, String> {
        if !installed() {
            let missing =
                "Phones need KDE Connect, which isn't installed: the app installer has it";
            return Err(t(missing, &[]));
        }
        let bus = Bus::session().map_err(|error| error.to_string())?;
        Ok(Phones { bus })
    }

    pub fn running(&self) -> bool {
        self.bus.has(SERVICE).unwrap_or(false)
    }

    fn ids(&self) -> io::Result<Vec<String>> {
        self.bus
            .call(SERVICE, PATH, DAEMON, "devices", &(false, false))
    }

    pub fn wake(&self) -> Result<(), String> {
        let done = self.ids().map(drop);
        done.map_err(|error| t("KDE Connect didn't start: %s", &[&error]))
    }

    fn read(&self, id: String) -> Option<Phone> {
        let path = place(&id, "").ok()?;
        let text = |key: &str| self.bus.property::<String>(SERVICE, &path, DEVICE, key);
        let yes = |key: &str| {
            let found = self.bus.property::<bool>(SERVICE, &path, DEVICE, key);
            found.unwrap_or(false)
        };
        let (paired, reachable) = (yes("isPaired"), yes("isReachable"));
        let (asked, asking) = (yes("isPairRequested"), yes("isPairRequestedByPeer"));
        let power = format!("{path}/battery");
        let face = format!("{DEVICE}.battery");
        let charge = || {
            self.bus
                .property::<i32>(SERVICE, &power, &face, "charge")
                .ok()
        };
        let charging = || {
            self.bus
                .property::<bool>(SERVICE, &power, &face, "isCharging")
                .ok()
        };
        let here = paired && reachable;
        let battery = here
            .then(charge)
            .flatten()
            .and_then(|one| u8::try_from(one).ok());
        Some(Phone {
            name: text("name").ok()?,
            kind: text("type").unwrap_or_default(),
            key: match asked || asking {
                true => text("verificationKey").unwrap_or_default(),
                false => String::new(),
            },
            charging: here.then(charging).flatten().unwrap_or(false),
            battery: battery.filter(|one| *one <= 100),
            paired,
            reachable,
            asked,
            asking,
            id,
        })
    }

    pub fn all(&self) -> Vec<Phone> {
        if !self.running() {
            return Vec::new();
        }
        let ids = self.ids().unwrap_or_default().into_iter();
        let mut found: Vec<Phone> = ids.filter_map(|id| self.read(id)).collect();
        found.retain(|phone| phone.paired || phone.reachable);
        found.sort_by_key(|phone| (!phone.paired, !phone.reachable, phone.name.to_lowercase()));
        found
    }

    fn call(&self, id: &str, act: Act) -> Result<(), String> {
        let (part, method) = act.call();
        let face = format!("{DEVICE}{}", part.replace('/', "."));
        self.bus
            .call(SERVICE, &place(id, part)?, &face, method, &())
            .map_err(|_| t("KDE Connect can't reach the phone", &[]))
    }

    pub fn act(&self, id: &str, act: Act) -> Result<(), String> {
        match self.running() {
            true => self.call(id, act),
            false => Err(t("KDE Connect isn't running", &[])),
        }
    }

    pub fn send(&self, id: &str, file: &str) -> Result<(), String> {
        let path = Path::new(file);
        if !path.is_file() {
            return Err(t("%s isn't a file here", &[&file]));
        }
        let link = address(path).map_err(|error| error.to_string())?;
        let face = format!("{DEVICE}.share");
        self.bus
            .call(SERVICE, &place(id, "/share")?, &face, "shareUrl", &(link,))
            .map_err(|_| t("KDE Connect can't reach the phone", &[]))
    }

    pub fn shares_clipboard(&self) -> Option<bool> {
        let paired: Vec<Phone> = self.all().into_iter().filter(|one| one.paired).collect();
        let on = |phone: &Phone| {
            let path = place(&phone.id, "").ok();
            let asked = path.map(|path| {
                self.bus
                    .call(SERVICE, &path, DEVICE, "isPluginEnabled", &(CLIPBOARD,))
            });
            asked.is_some_and(|on: io::Result<bool>| on.unwrap_or(false))
        };
        (!paired.is_empty()).then(|| paired.iter().all(on))
    }

    pub fn share_clipboard(&self, yes: bool) -> Result<(), String> {
        let paired: Vec<Phone> = self.all().into_iter().filter(|one| one.paired).collect();
        if paired.is_empty() {
            return Err(t("No phone is paired here", &[]));
        }
        for phone in paired {
            let path = place(&phone.id, "")?;
            let _: () = self
                .bus
                .call(
                    SERVICE,
                    &path,
                    DEVICE,
                    "setPluginEnabled",
                    &(CLIPBOARD, yes),
                )
                .map_err(|error| t("%s didn't change: %s", &[&phone.name, &error]))?;
        }
        Ok(())
    }
}
