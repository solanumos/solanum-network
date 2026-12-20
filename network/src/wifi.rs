use std::cmp::Reverse;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;

use solanum_common::bus::network::{Kind, Lock, Network as Seen};
use solanum_common::bus::zbus::zvariant::OwnedValue;
use solanum_common::words::t;

use crate::code::{self, Code};
use crate::nm::{Active, Device, Nm, Saved, Settings, owned, put};

pub const WIRELESS: &str = "802-11-wireless";
pub const CABLE: &str = "802-3-ethernet";
pub const SECURITY: &str = "802-11-wireless-security";
pub const LOGIN: &str = "802-1x";
const OWN_ADDRESSES: &str = "/usr/lib/NetworkManager/conf.d/50-solanum-wifi-addresses.conf";
const PRIVATE: [(&str, &str); 3] = [
    ("off", "permanent"),
    ("fixed", "stable"),
    ("changing", "random"),
];
const METERED: [(&str, i32); 3] = [("auto", 0), ("on", 1), ("off", 2)];
const PRIORITIES: std::ops::RangeInclusive<i32> = -999..=999;
const LONGEST_HOST: usize = 253;
const LONGEST_LABEL: usize = 63;
const NO_NAMES: [&str; 4] = ["disabled", "ignore", "link-local", "shared"];

pub struct Network {
    pub saved: Saved,
    pub active: Option<Active>,
}

pub struct Fact {
    pub label: String,
    pub value: String,
}

fn fact(label: &str, value: String) -> Option<Fact> {
    let label = t(label, &[]);
    (!value.is_empty()).then_some(Fact { label, value })
}

fn listed(value: &str) -> Vec<String> {
    let parts = value.split([',', ' ']).filter(|part| !part.is_empty());
    parts.map(str::to_string).collect()
}

fn host(name: &str) -> bool {
    let label = |part: &str| {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        (1..=LONGEST_LABEL).contains(&part.len())
            && part.bytes().all(plain)
            && !part.starts_with('-')
            && !part.ends_with('-')
    };
    name.len() <= LONGEST_HOST && name.split('.').all(label)
}

fn texts(words: &[String]) -> Option<OwnedValue> {
    (!words.is_empty()).then(|| owned(words.to_vec())).flatten()
}

impl Network {
    pub fn id(&self) -> String {
        self.saved.uuid()
    }

    pub fn name(&self) -> String {
        self.saved.name()
    }

    pub fn cable(&self) -> bool {
        self.saved.kind() == CABLE
    }

    pub fn on(&self) -> bool {
        self.active.as_ref().is_some_and(|active| active.on)
    }

    pub fn priority(&self) -> i32 {
        self.saved
            .value("connection", "autoconnect-priority")
            .unwrap_or(0)
    }

    pub fn hidden(&self) -> bool {
        self.saved.value(WIRELESS, "hidden").unwrap_or(false)
    }

    pub fn private(&self) -> &'static str {
        match self.saved.text(WIRELESS, "assigned-mac-address").as_str() {
            _ if self.cable() => "",
            "" if Path::new(OWN_ADDRESSES).exists() => "fixed",
            "" | "permanent" | "preserve" => "off",
            "stable" | "stable-ssid" => "fixed",
            "random" => "changing",
            _ => "other",
        }
    }

    pub fn metered(&self) -> &'static str {
        match self.saved.value("connection", "metered").unwrap_or(0) {
            1 => "on",
            2 => "off",
            _ => "auto",
        }
    }

    pub fn login(&self) -> String {
        self.saved.text(LOGIN, "identity")
    }

    fn fixed(&self) -> bool {
        self.saved.text("ipv4", "method") == "manual"
    }

    pub fn address(&self) -> String {
        match self.fixed() {
            true => self.saved.address(),
            false => String::new(),
        }
    }

    pub fn router(&self) -> String {
        match self.fixed() {
            true => self.saved.text("ipv4", "gateway"),
            false => String::new(),
        }
    }

    pub fn names(&self) -> Vec<String> {
        let servers = |part: &str| self.saved.words(part, "dns-data");
        [servers("ipv4"), servers("ipv6")].concat()
    }

    pub fn domains(&self) -> Vec<String> {
        self.saved.words("ipv4", "dns-search")
    }

    fn management(&self) -> String {
        self.saved.text(SECURITY, "key-mgmt")
    }

    pub fn shareable(&self) -> bool {
        let plain = ["", "owe", "wpa-psk", "sae"];
        !self.cable() && plain.contains(&self.management().as_str())
    }

    fn device(&self, nm: &Nm) -> Result<Option<Device>, String> {
        let active = self.active.as_ref().filter(|active| active.on);
        match active.and_then(|active| active.devices.first()) {
            Some(name) => nm.device(name),
            None => Ok(None),
        }
    }

    fn safety(&self, seen: Option<&Seen>) -> String {
        let management = self.management();
        let word = match (seen.map(|seen| seen.lock), management.as_str()) {
            (Some(Lock::Enterprise), _) | (None, "wpa-eap") => "WPA2, with a username",
            (None, "wpa-eap-suite-b-192") => "WPA3, with a username",
            (Some(Lock::Wpa3), _) | (None, "sae") => "WPA3",
            (Some(Lock::Password), _) | (None, "wpa-psk") => "WPA2",
            (Some(Lock::Old), _) | (None, "none" | "ieee8021x") => "WEP, which is easily broken",
            (_, "owe") => "None, but encrypted",
            _ => "None",
        };
        t(word, &[])
    }

    fn seen(&self, nm: &Nm) -> Option<Seen> {
        let manager = nm.manager();
        let adapters = manager.devices().unwrap_or_default();
        let wifi = adapters.into_iter().filter(|one| one.kind == Kind::Wifi);
        let name = self.saved.ssid();
        let find = |adapter| {
            let all = manager.networks(&adapter).unwrap_or_default();
            all.into_iter().find(|one| one.ssid == name)
        };
        wifi.filter_map(find).max_by_key(|one| one.active)
    }

    fn air(&self, nm: &Nm) -> Vec<Fact> {
        let seen = self.seen(nm);
        let signal = match &seen {
            Some(seen) => format!("{}%", seen.strength),
            None => t("Out of range", &[]),
        };
        let band = match seen.as_ref().map_or(0, |seen| seen.frequency) {
            0 => String::new(),
            frequency if frequency < 3000 => "2.4 GHz".to_string(),
            frequency if frequency < 5925 => "5 GHz".to_string(),
            _ => "6 GHz".to_string(),
        };
        let hidden = match self.hidden() {
            true => t("Yes", &[]),
            false => String::new(),
        };
        let facts = [
            fact("Signal", signal),
            fact("Security", self.safety(seen.as_ref())),
            fact("Hidden", hidden),
            fact("Band", band),
        ];
        facts.into_iter().flatten().collect()
    }

    pub fn facts(&self, nm: &Nm) -> Result<Vec<Fact>, String> {
        let mut facts = match self.cable() {
            true => Vec::new(),
            false => self.air(nm),
        };
        let Some(device) = self.device(nm)? else {
            let off = fact("Cable", t("Not connected", &[]));
            facts.extend(off.filter(|_| self.cable()));
            return Ok(facts);
        };
        let reach = nm.reach(&device);
        let speed = match reach.speed {
            0 => String::new(),
            speed => format!("{speed} Mb/s"),
        };
        let more = [
            fact("Speed", speed),
            fact("Address", reach.addresses.join(", ")),
            fact("IPv6 address", reach.modern.join(", ")),
            fact("Router", reach.router),
            fact("DNS", reach.names.join(", ")),
            fact("Hardware address", reach.hardware),
        ];
        facts.extend(more.into_iter().flatten());
        Ok(facts)
    }

    fn change(&self, nm: &Nm, edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
        nm.edit(&self.saved, edit)
    }

    fn change_now(&self, nm: &Nm, edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
        self.change(nm, edit)?;
        let active = self.active.as_ref().filter(|active| active.on);
        if let Some(name) = active.and_then(|active| active.devices.first()) {
            let _ = nm.reapply(name);
        }
        Ok(())
    }

    pub fn set_auto(&self, nm: &Nm, yes: bool) -> Result<(), String> {
        self.change(nm, |settings| {
            put(settings, "connection", "autoconnect", owned(yes));
        })
    }

    pub fn set_priority(&self, nm: &Nm, value: &str) -> Result<(), String> {
        let rule = "The priority is a whole number from -999 to 999";
        let number = value.parse().ok().filter(|one| PRIORITIES.contains(one));
        let number: i32 = number.ok_or_else(|| t(rule, &[]))?;
        self.change(nm, |settings| {
            put(
                settings,
                "connection",
                "autoconnect-priority",
                owned(number),
            );
        })
    }

    pub fn set_private(&self, nm: &Nm, mode: &str) -> Result<(), String> {
        if self.cable() {
            return Err(t("Only a Wi-Fi network has a private address", &[]));
        }
        let found = PRIVATE.iter().find(|(name, _)| *name == mode);
        let (_, word) =
            found.ok_or_else(|| t("The private address is off, fixed or changing", &[]))?;
        self.change(nm, |settings| {
            put(settings, WIRELESS, "cloned-mac-address", None);
            put(settings, WIRELESS, "assigned-mac-address", owned(*word));
        })
    }

    pub fn set_metered(&self, nm: &Nm, mode: &str) -> Result<(), String> {
        let found = METERED.iter().find(|(name, _)| *name == mode);
        let (_, number) = found.ok_or_else(|| t("Metered is auto, on or off", &[]))?;
        self.change_now(nm, |settings| {
            put(settings, "connection", "metered", owned(*number));
        })
    }

    pub fn set_names(&self, nm: &Nm, value: &str) -> Result<(), String> {
        let servers = match value {
            "auto" => Vec::new(),
            _ => listed(value),
        };
        let (mut old, mut modern) = (Vec::new(), Vec::new());
        for server in &servers {
            match server.parse::<IpAddr>() {
                Ok(IpAddr::V4(_)) => old.push(server.clone()),
                Ok(IpAddr::V6(_)) => modern.push(server.clone()),
                Err(_) => return Err(t("%s isn't an address", &[server])),
            }
        }
        self.change_now(nm, |settings| {
            for (part, servers) in [("ipv4", &old), ("ipv6", &modern)] {
                let shut = resolves_nothing(settings, part);
                let own = !old.is_empty() || !modern.is_empty();
                put(settings, part, "dns", None);
                put(settings, part, "dns-data", texts(servers).filter(|_| !shut));
                put(settings, part, "ignore-auto-dns", owned(own && !shut));
            }
        })
    }

    pub fn set_domains(&self, nm: &Nm, value: &str) -> Result<(), String> {
        let domains = match value {
            "none" => Vec::new(),
            _ => listed(value),
        };
        if let Some(bad) = domains.iter().find(|name| !host(name)) {
            return Err(t("%s isn't a domain", &[bad]));
        }
        self.change_now(nm, |settings| {
            for part in ["ipv4", "ipv6"] {
                let shut = resolves_nothing(settings, part);
                put(
                    settings,
                    part,
                    "dns-search",
                    texts(&domains).filter(|_| !shut),
                );
            }
        })
    }

    pub fn set_address(&self, nm: &Nm, value: &str) -> Result<(), String> {
        let words = listed(value);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let (address, router) = match words.as_slice() {
            ["auto"] => return self.automatic(nm),
            [address] => (*address, None),
            [address, router] => (*address, Some(*router)),
            _ => return Err(shape()),
        };
        let (address, prefix) = prefix(address)?;
        let inside = |other: Ipv4Addr| {
            let mask = u32::MAX << (32 - prefix);
            other != address && u32::from(other) & mask == u32::from(address) & mask
        };
        let router = router.map(|text| {
            let found = text.parse::<Ipv4Addr>().ok().filter(|one| inside(*one));
            found.ok_or_else(|| {
                let wrong = "The router is another address on the same network as %s";
                t(wrong, &[&address])
            })
        });
        let router = router.transpose()?;
        let mut kept: HashMap<String, OwnedValue> = HashMap::new();
        kept.extend(owned(address.to_string()).map(|value| ("address".to_string(), value)));
        kept.extend(owned(prefix).map(|value| ("prefix".to_string(), value)));
        self.change_now(nm, |settings| {
            put(settings, "ipv4", "method", owned("manual"));
            put(settings, "ipv4", "addresses", None);
            put(settings, "ipv4", "address-data", owned(vec![kept]));
            let router = router.and_then(|router| owned(router.to_string()));
            put(settings, "ipv4", "gateway", router);
        })
    }

    fn automatic(&self, nm: &Nm) -> Result<(), String> {
        self.change_now(nm, by_itself)
    }

    pub fn code(&self, nm: &Nm) -> Result<Code, String> {
        if self.cable() {
            return Err(t("Only a Wi-Fi network has a code", &[]));
        }
        let name = self.saved.ssid();
        match self.management().as_str() {
            "" | "owe" => code::wifi(&name, None, self.hidden()),
            "wpa-psk" | "sae" => {
                let password = nm.secret(&self.saved, SECURITY, "psk");
                let kept = "NetworkManager didn't give the password of %s";
                let password = password.ok_or_else(|| t(kept, &[&self.name()]))?;
                code::wifi(&name, Some(&password), self.hidden())
            }
            _ => {
                let login = "%s takes a username, so a code can't hold it";
                Err(t(login, &[&self.name()]))
            }
        }
    }

    pub fn forget(&self, nm: &Nm) -> Result<(), String> {
        match self.cable() {
            true => Err(t("Only a Wi-Fi network can be forgotten", &[])),
            false => nm.delete(&self.saved),
        }
    }

    pub fn afresh(&self, nm: &Nm) -> Result<(), String> {
        self.change_now(nm, |settings| {
            settings.remove(LOGIN);
            by_itself(settings);
            for part in ["ipv4", "ipv6"] {
                for key in ["dns", "dns-data", "dns-search", "ignore-auto-dns"] {
                    put(settings, part, key, None);
                }
            }
            for key in ["metered", "autoconnect", "autoconnect-priority"] {
                put(settings, "connection", key, None);
            }
        })
    }
}

fn by_itself(settings: &mut Settings) {
    put(settings, "ipv4", "method", owned("auto"));
    for key in ["addresses", "address-data", "gateway"] {
        put(settings, "ipv4", key, None);
    }
}

fn resolves_nothing(settings: &Settings, part: &str) -> bool {
    let method = settings
        .get(part)
        .and_then(|values| values.get("method")?.try_clone().ok());
    let method = method.and_then(|method| String::try_from(method).ok());
    method.is_some_and(|method| NO_NAMES.contains(&method.as_str()))
}

fn shape() -> String {
    t(
        "The address looks like 192.168.1.50/24, then the router's",
        &[],
    )
}

fn prefix(text: &str) -> Result<(Ipv4Addr, u32), String> {
    let (address, prefix) = text.split_once('/').ok_or_else(shape)?;
    let address = address.parse().map_err(|_| shape())?;
    let plain = !prefix.is_empty() && prefix.bytes().all(|byte| byte.is_ascii_digit());
    let prefix = prefix.parse().ok().filter(|_| plain).ok_or_else(shape)?;
    match (1..=32).contains(&prefix) {
        true => Ok((address, prefix)),
        false => Err(shape()),
    }
}

pub fn all(nm: &Nm) -> Result<Vec<Network>, String> {
    let mut actives = nm.actives()?;
    let mut found = Vec::new();
    for saved in nm.saved()? {
        let kind = saved.kind();
        let own = kind == CABLE || (kind == WIRELESS && saved.text(WIRELESS, "mode") != "ap");
        if !own {
            continue;
        }
        let uuid = saved.uuid();
        let at = actives.iter().position(|one| one.uuid == uuid);
        let active = at.map(|at| actives.swap_remove(at));
        found.push(Network { saved, active });
    }
    found.sort_by_key(|one| {
        (
            !one.on(),
            Reverse(one.priority()),
            one.name().to_lowercase(),
        )
    });
    Ok(found)
}

pub fn known(nm: &Nm) -> Result<Vec<Network>, String> {
    let mut found = all(nm)?;
    found.retain(|one| !one.cable());
    Ok(found)
}

pub fn find(nm: &Nm, word: &str) -> Result<Network, String> {
    let mut all = all(nm)?;
    let (at, missing) = match word {
        "" => (
            all.iter().position(|one| one.on() && !one.cable()),
            t("You aren't on a Wi-Fi network", &[]),
        ),
        "cable" => (
            all.iter().position(Network::cable),
            t("This computer has no cable connection", &[]),
        ),
        _ => (
            all.iter().position(|one| one.id() == word),
            t("That network isn't saved", &[]),
        ),
    };
    at.map(|at| all.swap_remove(at)).ok_or(missing)
}

pub fn reset(nm: &Nm) -> Result<usize, String> {
    let mut forgotten = 0;
    for network in all(nm)? {
        match network.cable() {
            true => network.afresh(nm)?,
            false => {
                network.forget(nm)?;
                forgotten += 1;
            }
        }
    }
    Ok(forgotten)
}
