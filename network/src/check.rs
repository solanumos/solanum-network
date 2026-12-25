use solanum_common::run::Limit;
use solanum_common::status::Status;
use solanum_common::words::t;

use crate::nm::Nm;
use crate::{vpn, wifi};

const NAME: &str = "debian.org";
const OUTSIDE: &str = "9.9.9.9";
const ANSWERING: u64 = 5;
const RESOLVING: u64 = 10;
const FULL: u32 = 4;
const PORTAL: u32 = 2;

pub struct Finding {
    pub status: Status,
    pub text: String,
    pub fix: String,
}

fn finding(status: Status, text: String, fix: &str) -> Finding {
    let fix = match fix {
        "" => String::new(),
        _ => t(fix, &[]),
    };
    Finding { status, text, fix }
}

fn radio(nm: &Nm) -> Finding {
    let devices = nm.devices().unwrap_or_default();
    if !devices.iter().any(|one| one.kind == crate::nm::WIFI) {
        return finding(Status::NotRun, t("There's no Wi-Fi adapter", &[]), "");
    }
    if !nm.flag("WirelessHardwareEnabled") {
        return finding(
            Status::Warn,
            t("Wi-Fi is off with the hardware switch", &[]),
            "Press the keyboard's wireless key, or flip the switch on the case",
        );
    }
    match nm.wifi_on() {
        true => finding(Status::Pass, t("Wi-Fi is on", &[]), ""),
        false => finding(Status::NotRun, t("Wi-Fi is off", &[]), ""),
    }
}

fn router(address: &str, fine: bool) -> Finding {
    if address.is_empty() {
        return finding(
            Status::Warn,
            t("This network gave no router", &[]),
            "Check the address you set for this network",
        );
    }
    let args = ["-n", "-c", "1", "-W", "2", address];
    match Limit::secs(ANSWERING).capture("ping", &args) {
        Err(_) => finding(
            Status::NotRun,
            t("The router wasn't tried: ping isn't installed", &[]),
            "",
        ),
        Ok(output) if output.ok() => {
            let words = t("The router answers (%s)", &[&address]);
            finding(Status::Pass, words, "")
        }
        Ok(_) if fine => {
            let words = "The router (%s) doesn't answer, as some never do";
            finding(Status::NotRun, t(words, &[&address]), "")
        }
        Ok(_) => finding(
            Status::Warn,
            t("The router (%s) doesn't answer", &[&address]),
            "Restart the router, or move closer to it",
        ),
    }
}

fn way(nm: &Nm) -> Option<u32> {
    let checks = nm.flag("ConnectivityCheckAvailable") && nm.flag("ConnectivityCheckEnabled");
    checks.then(|| nm.connectivity())
}

fn outside() -> bool {
    let args = ["-n", "-c", "2", "-i", "0.2", "-W", "1", OUTSIDE];
    let tried = Limit::secs(ANSWERING).capture("ping", &args);
    tried.map_or(true, |output| output.ok())
}

fn resolves() -> bool {
    let asked = Limit::secs(RESOLVING).capture("getent", &["ahosts", NAME]);
    asked.is_ok_and(|output| output.ok())
}

fn tunnels(nm: &Nm) -> String {
    let all = vpn::all(nm).unwrap_or_default();
    let on = all.iter().filter(|one| one.state() == "on");
    on.map(|one| one.name()).collect::<Vec<_>>().join(", ")
}

fn internet(way: Option<u32>, out: bool, vpn: &str) -> Finding {
    match way {
        Some(FULL) if vpn.is_empty() => {
            finding(Status::Pass, t("The internet is reachable", &[]), "")
        }
        Some(PORTAL) => finding(
            Status::Warn,
            t("This network wants you to sign in first", &[]),
            "Open any web page in the browser",
        ),
        _ if !vpn.is_empty() => finding(
            Status::Warn,
            t("%s is on, and may be what's in the way", &[&vpn]),
            "Disconnect it, then check again",
        ),
        None if out => {
            let words = t("NetworkManager's internet check is off", &[]);
            finding(Status::NotRun, words, "")
        }
        _ => finding(
            Status::Warn,
            t("This network has no way to the internet", &[]),
            "Restart the router; if other devices are online, forget this network and join it again",
        ),
    }
}

fn names(found: bool, blamed: bool) -> Finding {
    match found {
        true => finding(Status::Pass, t("Names are found", &[]), ""),
        false if blamed => finding(
            Status::Warn,
            t("Names aren't found (%s)", &[&NAME]),
            "Set DNS servers of your own for this network, such as 9.9.9.9",
        ),
        false => finding(Status::NotRun, t("Names aren't found (%s)", &[&NAME]), ""),
    }
}

pub fn all(nm: &Nm) -> Vec<Finding> {
    let networks = match wifi::all(nm) {
        Ok(networks) => networks,
        Err(why) => {
            let fix = "Start it with: systemctl start NetworkManager";
            return vec![finding(Status::Fail, why, fix)];
        }
    };
    if !nm.flag("NetworkingEnabled") {
        let fix = "Turn it on with: nmcli networking on";
        return vec![finding(Status::Fail, t("Networking is off", &[]), fix)];
    }
    let mut found = vec![radio(nm)];
    let on: Vec<_> = networks.iter().filter(|one| one.on()).collect();
    if on.is_empty() {
        found.push(finding(
            Status::Warn,
            t("Not connected to a network", &[]),
            "Join one from the bar, or plug in a cable",
        ));
        return found;
    }
    let names_of: Vec<String> = on.iter().map(|one| one.name()).collect();
    found.push(finding(
        Status::Pass,
        t("Connected to %s", &[&names_of.join(", ")]),
        "",
    ));
    let devices = on.iter().filter_map(|one| {
        let name = one.active.as_ref()?.devices.first()?;
        nm.device(name).ok()?
    });
    let routers = devices.map(|device| nm.reach(&device).router);
    let first = routers.into_iter().find(|router| !router.is_empty());
    let (way, named) = (way(nm), resolves());
    let portal = way == Some(PORTAL);
    let on_vpn = tunnels(nm);
    let trusted = named && (way.is_some() || on_vpn.is_empty());
    let out = way == Some(FULL) || !portal && (trusted || outside());
    let fine = named && out && (way.is_none() || way == Some(FULL));
    let vpn = match fine || portal {
        true => String::new(),
        false => on_vpn,
    };
    let silent = named || out || portal || !vpn.is_empty();
    found.push(router(&first.unwrap_or_default(), silent));
    found.push(internet(way, out, &vpn));
    found.push(names(named, out && vpn.is_empty()));
    found
}
