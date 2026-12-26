use std::fs;

use solanum_common::words::t;

use crate::nm::{Nm, Saved, owned};

const ZONE: &str = "home";
const WIRED: &str = "802-3-ethernet";
const WIRELESS: &str = "802-11-wireless";
const POWER: &str = "/sys/class/power_supply";

pub struct Network {
    nm: Nm,
    saved: Saved,
    device: String,
}

fn laptop() -> bool {
    let supplies = fs::read_dir(POWER).into_iter().flatten().flatten();
    supplies.into_iter().any(|supply| {
        let read = |name: &str| fs::read_to_string(supply.path().join(name)).unwrap_or_default();
        read("type").trim() == "Battery" && read("scope").trim() != "Device"
    })
}

impl Network {
    pub fn here() -> Result<Network, String> {
        let nm = Nm::open()?;
        let actives = nm.actives()?;
        let mut found: Vec<(Saved, String)> = Vec::new();
        for saved in nm.saved()? {
            let active = actives
                .iter()
                .find(|one| one.on && one.uuid == saved.uuid());
            let device = active.and_then(|active| active.devices.first());
            if let Some(device) = device {
                found.push((saved, device.clone()));
            }
        }
        let kinds = match laptop() {
            true => [WIRELESS, WIRED],
            false => [WIRED, WIRELESS],
        };
        for kind in kinds {
            let ours = |(saved, _): &(Saved, String)| {
                saved.kind() == kind && saved.text(WIRELESS, "mode") != "ap"
            };
            if let Some(at) = found.iter().position(ours) {
                let (saved, device) = found.swap_remove(at);
                return Ok(Network { nm, saved, device });
            }
        }
        Err(t("You aren't connected to a network", &[]))
    }

    pub fn name(&self) -> String {
        self.saved.name()
    }

    pub fn trusted(&self) -> bool {
        self.saved
            .text("connection", "zone")
            .eq_ignore_ascii_case(ZONE)
    }

    pub fn trustable(&self) -> Result<(), String> {
        let name = self.name();
        if self.saved.kind() == WIRED {
            let cable =
                "%s can't be trusted: a laptop's cable can be any network it's plugged into";
            return match laptop() {
                true => Err(t(cable, &[&name])),
                false => Ok(()),
            };
        }
        let keys = self.saved.text("802-11-wireless-security", "key-mgmt");
        let open =
            "%s can't be trusted: it has no password, so anyone can start a network with that name";
        match keys.as_str() {
            "" | "owe" => Err(t(open, &[&name])),
            _ => Ok(()),
        }
    }

    pub fn trust(&self, yes: bool) -> Result<String, String> {
        if yes {
            self.trustable()?;
        }
        let zone = if yes { owned(ZONE) } else { None };
        self.nm.change(&self.saved, "connection", "zone", zone)?;
        let now = self.nm.reapply(&self.device).is_ok();
        let words = match (yes, now) {
            (true, true) => {
                "%s is trusted now: LocalSend, KDE Connect and what you share can be reached on it"
            }
            (true, false) => "%s is trusted, from the next time you connect to it",
            (false, true) => "%s isn't trusted any more: nothing here can be reached on it",
            (false, false) => "%s isn't trusted, from the next time you connect to it",
        };
        Ok(t(words, &[&self.name()]))
    }
}
