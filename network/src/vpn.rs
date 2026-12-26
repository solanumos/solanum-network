use std::env;
use std::fs::{self, DirBuilder};
use std::io::{self, IsTerminal};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use solanum_common::run::Limit;
use solanum_common::words::t;
use solanum_common::{fs as files, paths};

use crate::nm::{Active, Ending, Nm, Saved, Trouble, owned};

const WIREGUARD: &str = "wireguard";
const VPN: &str = "vpn";
const OPENVPN: &str = "/usr/lib/NetworkManager/VPN/nm-openvpn-service.name";
const LONGEST: usize = 15;
const MOST: u64 = 1 << 20;
const IMPORTING: u64 = 60;
const CONNECTING: Duration = Duration::from_secs(90);

pub struct Vpn {
    saved: Saved,
    active: Option<Active>,
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Vpn {
    pub fn id(&self) -> String {
        self.saved.uuid()
    }

    pub fn name(&self) -> String {
        self.saved.name()
    }

    pub fn wireguard(&self) -> bool {
        self.saved.kind() == WIREGUARD
    }

    pub fn kind(&self) -> &'static str {
        let service = self.saved.text(VPN, "service-type");
        match (self.wireguard(), service.ends_with(".openvpn")) {
            (true, _) => "WireGuard",
            (false, true) => "OpenVPN",
            (false, false) => "VPN",
        }
    }

    pub fn state(&self) -> &'static str {
        match &self.active {
            Some(active) if active.on => "on",
            Some(_) => "connecting",
            None => "off",
        }
    }

    pub fn automatic(&self) -> bool {
        self.saved.automatic()
    }
}

pub fn all(nm: &Nm) -> Result<Vec<Vpn>, String> {
    let mut actives = nm.actives()?;
    let mut found = Vec::new();
    for saved in nm.saved()? {
        if ![WIREGUARD, VPN].contains(&saved.kind().as_str()) {
            continue;
        }
        let uuid = saved.uuid();
        let at = actives.iter().position(|one| one.uuid == uuid);
        let active = at.map(|at| actives.swap_remove(at));
        found.push(Vpn { saved, active });
    }
    found.sort_by_key(|one| one.name().to_lowercase());
    Ok(found)
}

pub fn find(nm: &Nm, word: &str) -> Result<Vpn, String> {
    let mut all = all(nm)?;
    let by_id = all.iter().position(|one| one.id() == word);
    let at = by_id.or_else(|| all.iter().position(|one| one.name() == word));
    at.map(|at| all.swap_remove(at))
        .ok_or_else(|| t("There's no VPN named %s", &[&word]))
}

fn failed(name: &str, ending: Ending) -> String {
    let words = match ending {
        Ending::Wrong | Ending::Refused => {
            "%s refused the username or the password. Check them, then connect again"
        }
        Ending::NoPassword => "%s got no password. Connect again, and type it in",
        Ending::Silent => "%s's server didn't answer. Check the internet, or try again later",
        Ending::Other => "%s didn't start",
    };
    t(words, &[&name])
}

pub fn connect(nm: &Nm, one: &Vpn, stopped: impl Fn() -> bool) -> Result<(), Trouble> {
    if one.state() == "on" {
        return Ok(());
    }
    let name = one.name();
    let done = match io::stdin().is_terminal() {
        true => {
            let uuid = one.id();
            let args = ["--ask", "--wait", "90", "connection", "up", "uuid", &uuid];
            let done = Command::new("nmcli").args(args).status();
            match done.is_ok_and(|status| status.success()) {
                true => Ok(()),
                false => Err(failed(&name, Ending::Other).into()),
            }
        }
        false => {
            let failed = |ending| failed(&name, ending);
            nm.up(&one.saved, None, CONNECTING, false, failed, stopped)
        }
    };
    match done {
        Err(Trouble::Failed(_)) if !one.wireguard() && !nm.way_out() => {
            let nowhere = "There's no network. Connect to one, then start %s again";
            Err(t(nowhere, &[&name]).into())
        }
        done => done,
    }
}

pub fn disconnect(nm: &Nm, one: &Vpn) -> Result<(), String> {
    match &one.active {
        Some(active) => nm.down(active),
        None => Ok(()),
    }
}

pub fn remove(nm: &Nm, one: &Vpn) -> Result<(), String> {
    nm.delete(&one.saved)
}

pub fn choose(nm: &Nm, chosen: Option<&Vpn>) -> Result<(), String> {
    let wanted = chosen.map(Vpn::id);
    for one in all(nm)?.iter().filter(|one| one.wireguard()) {
        let yes = Some(one.id()) == wanted;
        if one.automatic() != yes {
            nm.change(&one.saved, "connection", "autoconnect", owned(yes))?;
        }
    }
    Ok(())
}

fn device(name: &str, taken: &[String]) -> String {
    let plain = |letter: &char| letter.is_ascii_alphanumeric() || "_=+.-".contains(*letter);
    let bare: String = name.chars().filter(plain).take(LONGEST).collect();
    let bare = match bare.trim_matches('.') {
        "" => "wg".to_string(),
        _ => bare,
    };
    if !taken.contains(&bare) {
        return bare;
    }
    let numbered = (2..100).map(|number| {
        let tail = number.to_string();
        let head: String = bare.chars().take(LONGEST - tail.len()).collect();
        head + &tail
    });
    numbered
        .into_iter()
        .find(|name| !taken.contains(name))
        .unwrap_or(bare)
}

fn copied(file: &Path, device: &str) -> Result<(Scratch, PathBuf), String> {
    let failed = |error: io::Error| t("%s can't be read: %s", &[&file.display(), &error]);
    let data = files::read(file, MOST).map_err(failed)?;
    let folder = paths::runtime().join(format!("vpn-{}", std::process::id()));
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(&folder).map_err(failed)?;
    let scratch = Scratch(folder);
    let place = scratch.0.join(format!("{device}.conf"));
    files::install(&place, &data, 0o600).map_err(failed)?;
    Ok((scratch, place))
}

fn imported(kind: &str, file: &Path) -> Result<String, String> {
    let file = file.to_string_lossy();
    let args = ["connection", "import", "type", kind, "file", &file];
    let output = Limit::secs(IMPORTING)
        .english()
        .capture("nmcli", &args)
        .map_err(|error| t("nmcli can't start: %s", &[&error]))?;
    if !output.ok() {
        let errors = output.errors();
        let said = errors.trim().trim_start_matches("Error: ");
        return Err(said.to_string());
    }
    let text = output.text();
    let uuid = text.split(['(', ')']).find(|part| {
        part.len() == 36
            && part
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    });
    uuid.map(str::to_string)
        .ok_or_else(|| t("NetworkManager didn't say what it added", &[]))
}

fn settled(nm: &Nm, uuid: &str, name: &str) -> Result<Vpn, String> {
    let one = find(nm, uuid)?;
    nm.change(&one.saved, "connection", "autoconnect", owned(false))?;
    let one = find(nm, uuid)?;
    if one.name() != name {
        nm.change(&one.saved, "connection", "id", owned(name))?;
    }
    let one = find(nm, uuid)?;
    disconnect(nm, &one)?;
    find(nm, uuid)
}

pub fn add(nm: &Nm, file: &str) -> Result<Vpn, String> {
    let path = env::current_dir().unwrap_or_default().join(file);
    let text = |part: Option<&std::ffi::OsStr>| {
        part.and_then(|part| part.to_str())
            .unwrap_or_default()
            .to_string()
    };
    let (name, end) = (
        text(path.file_stem()),
        text(path.extension()).to_lowercase(),
    );
    let wireguard = match end.as_str() {
        "conf" => true,
        "ovpn" => false,
        _ => {
            return Err(t(
                "%s isn't a WireGuard file (.conf) or an OpenVPN file (.ovpn)",
                &[&file],
            ));
        }
    };
    if !path.is_file() {
        return Err(t("%s isn't a file here", &[&file]));
    }
    if !wireguard && !Path::new(OPENVPN).exists() {
        let missing = "OpenVPN files need the OpenVPN extra: Software has it";
        return Err(t(missing, &[]));
    }
    let known = all(nm)?;
    if known.iter().any(|one| one.name() == name) {
        let there =
            "A VPN named %s is here already: remove it first, or give the file another name";
        return Err(t(there, &[&name]));
    }
    let uuid = if wireguard {
        let taken = known
            .iter()
            .map(|one| one.saved.text("connection", "interface-name"));
        let (_scratch, place) = copied(&path, &device(&name, &taken.collect::<Vec<_>>()))?;
        let said = |why: String| why.replace(&*place.to_string_lossy(), file);
        imported(WIREGUARD, &place).map_err(said)?
    } else {
        imported("openvpn", &path)?
    };
    settled(nm, &uuid, &name).inspect_err(|_| {
        if let Ok(one) = find(nm, &uuid) {
            let _ = remove(nm, &one);
        }
    })
}
