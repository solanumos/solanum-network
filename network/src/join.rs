use std::time::Duration;

use solanum_common::words::t;

use crate::nm::{Device, Ending, Nm, Saved, Settings, Trouble, WIFI, WIRED, copied, owned, put};
use crate::wifi::{self, LOGIN, Network, SECURITY, WIRELESS};

const FRESH_ID: &str = "/proc/sys/kernel/random/uuid";
const JOINING: Duration = Duration::from_secs(40);
const LONGEST: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Peap,
    Ttls,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub user: String,
    pub method: Method,
    pub proven: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Joining {
    pub name: String,
    pub hidden: bool,
    pub login: Option<Login>,
}

impl Method {
    pub fn named(word: &str) -> Option<Method> {
        match word {
            "peap" => Some(Method::Peap),
            "ttls" => Some(Method::Ttls),
            _ => None,
        }
    }

    fn words(self) -> (&'static str, &'static str) {
        match self {
            Method::Peap => ("peap", "mschapv2"),
            Method::Ttls => ("ttls", "pap"),
        }
    }
}

fn line(text: &str) -> bool {
    !text.contains(char::is_control)
}

impl Login {
    fn write(&self, settings: &mut Settings, password: &str) {
        let (outer, inner) = self.method.words();
        settings.remove(LOGIN);
        put(settings, LOGIN, "eap", owned(vec![outer.to_string()]));
        put(settings, LOGIN, "phase2-auth", owned(inner));
        put(settings, LOGIN, "identity", owned(self.user.as_str()));
        put(settings, LOGIN, "password", owned(password));
        put(settings, LOGIN, "system-ca-certs", owned(self.proven));
    }
}

impl Joining {
    pub fn check(&self) -> Result<(), String> {
        let name = &self.name;
        if name.is_empty() || name.len() > LONGEST || !line(name) {
            let rule = "A network's name is 1 to 32 bytes on one line";
            return Err(t(rule, &[]));
        }
        match &self.login {
            Some(login) if login.user.is_empty() || !line(&login.user) => {
                Err(t("A username is one line", &[]))
            }
            _ => Ok(()),
        }
    }

    fn refused(&self, name: &str, password: &str, ending: Ending) -> String {
        let words = match &self.login {
            None if ending == Ending::Wrong => "The password for %s isn't right",
            Some(login) if login.proven => {
                "%s didn't let you in: check the username and the password, or try without checking its certificate"
            }
            Some(_) => {
                "%s didn't let you in: check the username, the password and the kind of sign-in"
            }
            None if !password.is_empty() => "%s didn't answer: check the name and the password",
            None => "%s didn't answer: check the name",
        };
        t(words, &[&name])
    }

    fn secure(&self, settings: &mut Settings, management: &str, password: &str) {
        match &self.login {
            Some(login) => {
                put(settings, SECURITY, "key-mgmt", owned("wpa-eap"));
                login.write(settings, password);
            }
            None if password.is_empty() => {
                settings.remove(SECURITY);
            }
            None => {
                put(settings, SECURITY, "key-mgmt", owned(management));
                put(settings, SECURITY, "psk", owned(password));
            }
        }
    }

    fn fresh(&self, management: &str, password: &str) -> Result<(String, Settings), String> {
        let id =
            std::fs::read_to_string(FRESH_ID).map_err(|error| format!("{FRESH_ID}: {error}"))?;
        let id = id.trim().to_string();
        let mut settings = Settings::new();
        put(&mut settings, "connection", "id", owned(self.name.as_str()));
        put(&mut settings, "connection", "uuid", owned(id.as_str()));
        put(&mut settings, "connection", "type", owned(WIRELESS));
        let ssid = owned(self.name.as_bytes().to_vec());
        put(&mut settings, WIRELESS, "ssid", ssid);
        if self.hidden {
            put(&mut settings, WIRELESS, "hidden", owned(true));
        }
        self.secure(&mut settings, management, password);
        Ok((id, settings))
    }
}

fn saved(nm: &Nm, fits: impl Fn(&Saved) -> bool) -> Result<Option<Saved>, String> {
    Ok(nm.saved()?.into_iter().find(fits))
}

fn whole(nm: &Nm, one: &Saved) -> Settings {
    let mut settings = copied(one.settings());
    for (section, key) in [(SECURITY, "psk"), (LOGIN, "password")] {
        if settings.contains_key(section) {
            let secret = nm.secret(one, section, key);
            if let Some(secret) = secret {
                put(&mut settings, section, key, owned(secret));
            }
        }
    }
    settings
}

fn again(
    nm: &Nm,
    one: &Saved,
    device: &Device,
    given: bool,
    failed: impl Fn(Ending) -> String,
    edit: impl FnOnce(&mut Settings),
    stopped: &impl Fn() -> bool,
) -> Result<(), Trouble> {
    let before = whole(nm, one);
    nm.edit(one, edit)?;
    let done = nm.up(one, Some(device), JOINING, given, failed, stopped);
    if done.is_err() {
        nm.edit(one, |settings| *settings = before)?;
    }
    done
}

fn adapter(nm: &Nm) -> Result<Device, String> {
    let found = nm.devices()?.into_iter().find(|one| one.kind == WIFI);
    found.ok_or_else(|| t("This computer has no Wi-Fi adapter", &[]))
}

fn socket(nm: &Nm, network: &Network) -> Result<Device, String> {
    let on = network.active.as_ref();
    let on = on.and_then(|active| active.devices.first().cloned());
    let bound = network.saved.text("connection", "interface-name");
    let mut all = nm.devices()?;
    all.retain(|one| one.kind == WIRED);
    let named = |name: &String| all.iter().position(|one| &one.name == name);
    let at = on.as_ref().and_then(named).or_else(|| named(&bound));
    match all.is_empty() {
        true => Err(t("This computer has no cable socket", &[])),
        false => Ok(all.swap_remove(at.unwrap_or(0))),
    }
}

pub fn join(
    nm: &Nm,
    joining: &Joining,
    password: &str,
    stopped: impl Fn() -> bool,
) -> Result<(), Trouble> {
    joining.check()?;
    let device = adapter(nm)?;
    let given = !password.is_empty();
    let failed = |ending| joining.refused(&joining.name, password, ending);
    let same = |one: &Saved| one.kind() == WIRELESS && one.ssid() == joining.name;
    if let Some(one) = saved(nm, same)? {
        let now = match one.text(SECURITY, "key-mgmt").as_str() {
            "sae" => "sae",
            _ => "wpa-psk",
        };
        let edit = |settings: &mut Settings| {
            if given {
                joining.secure(settings, now, password);
            }
        };
        return again(nm, &one, &device, given, failed, edit, &stopped);
    }
    let kinds: &[&str] = match joining.login.is_none() && given {
        true => &["wpa-psk", "sae"],
        false => &["wpa-psk"],
    };
    let wrong = Trouble::Failed(failed(Ending::Wrong));
    let mut last = Trouble::Failed(failed(Ending::Other));
    for management in kinds {
        let (id, settings) = joining.fresh(management, password)?;
        nm.add(&settings)?;
        let Some(one) = saved(nm, |one| one.uuid() == id)? else {
            return Err(last);
        };
        let done = nm.up(&one, Some(&device), JOINING, given, failed, &stopped);
        let Err(trouble) = done else {
            return Ok(());
        };
        nm.delete(&one)?;
        if trouble == Trouble::Stopped || trouble == wrong {
            return Err(trouble);
        }
        last = trouble;
    }
    Err(last)
}

pub fn sign_in(
    nm: &Nm,
    login: &Login,
    password: &str,
    stopped: impl Fn() -> bool,
) -> Result<(), Trouble> {
    let network = wifi::find(nm, "cable")?;
    let name = network.name();
    let joining = Joining {
        name: name.clone(),
        hidden: false,
        login: Some(login.clone()),
    };
    joining.check()?;
    let device = socket(nm, &network)?;
    let failed = |ending| joining.refused(&name, password, ending);
    let edit = |settings: &mut Settings| login.write(settings, password);
    let done = again(nm, &network.saved, &device, true, failed, edit, &stopped);
    if done.is_err() && network.on() {
        let _ = nm.start(&network.saved, Some(&device));
    }
    done
}

pub fn sign_out(nm: &Nm) -> Result<(), String> {
    let network = wifi::find(nm, "cable")?;
    nm.edit(&network.saved, |settings| {
        settings.remove(LOGIN);
    })?;
    if let Ok(device) = socket(nm, &network) {
        let _ = nm.start(&network.saved, Some(&device));
    }
    Ok(())
}
