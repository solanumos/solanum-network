use std::env;
use std::io::{self, IsTerminal};
use std::process::ExitCode;

use serde_json::json;
use solanum_common::events::Kind;
use solanum_common::words::{self, t};
use solanum_common::{log, print};
use solanum_network::code::{digits, halves};
use solanum_network::hotspot::Hotspot;
use solanum_network::nm::Trouble;
use solanum_network::tell::Teller;

const PROGRAM: &str = "solanum-hotspot";
const HELP: &str = "\
solanum-hotspot: share this computer's connection over Wi-Fi

Usage: solanum-hotspot [COMMAND]

  (no command)            whether it's on, and how many have joined
  on, off, toggle         start it, or stop it
  code                    draw a code a phone's camera joins with
  password                show its password
  password -              read a new one from the input

Change it
  get on | name | band    what's set
  set name NAME           the name others see
  set band auto | 2.4 | 5 2.4 GHz reaches further, 5 GHz is faster
  set on yes | no         as on and off do

For other programs
  --json                  its state, or its code, as JSON
  --events                on, off and toggle as they go

It shares a cable or a mobile connection. While it's on, the Wi-Fi adapter is
the hotspot, so this computer leaves its own Wi-Fi network. The first time,
it's named after this computer and gets a password made up for it.";

type Done = Result<(), Trouble>;

fn yes_no(yes: bool) -> &'static str {
    if yes { "yes" } else { "no" }
}

fn joined(count: usize) -> String {
    match count {
        0 => t("Nothing has joined yet", &[]),
        1 => t("1 device has joined", &[]),
        _ => t("%d devices have joined", &[&count]),
    }
}

fn show(asked: bool) -> Done {
    let hotspot = match Hotspot::open() {
        Err(why) if asked => {
            println!("{}", json!({"adapter": null, "why": why, "on": false}));
            return Ok(());
        }
        hotspot => hotspot?,
    };
    let adapter = hotspot.adapter();
    let (on, count) = (hotspot.on(), hotspot.joined());
    if asked {
        println!(
            "{}",
            json!({
                "adapter": adapter.as_ref().ok().map(|device| &device.name),
                "why": adapter.as_ref().err(),
                "on": on,
                "set_up": hotspot.set_up(),
                "name": hotspot.name(),
                "band": hotspot.band(),
                "devices": count,
                "words": if on { joined(count) } else { t("Off", &[]) },
            })
        );
        return Ok(());
    }
    adapter?;
    let name = hotspot.name();
    match on {
        true => println!("{}", t("%s is on. %s", &[&name, &joined(count)])),
        false => println!("{}", t("%s is off", &[&name])),
    }
    Ok(())
}

fn turn(on: Option<bool>, teller: &Teller) -> Done {
    let mut hotspot = Hotspot::open()?;
    let on = on.unwrap_or(!hotspot.on());
    if on {
        let name = hotspot.name();
        teller.say(Kind::Busy, &t("Starting the hotspot %s", &[&name]));
    }
    hotspot.turn(on, || teller.stopped())?;
    let words = match on {
        true => t("%s is on", &[&hotspot.name()]),
        false => t("The hotspot is off", &[]),
    };
    teller.say(Kind::Ok, &words);
    Ok(())
}

fn get(key: &str) -> Done {
    let hotspot = Hotspot::open()?;
    match key {
        "on" => println!("{}", yes_no(hotspot.on())),
        "name" => println!("{}", hotspot.name()),
        _ => println!("{}", hotspot.band()),
    }
    Ok(())
}

fn password(new: bool, teller: &Teller) -> Done {
    let mut hotspot = Hotspot::open()?;
    if !new {
        let found = hotspot.password();
        let found = found.ok_or_else(|| t("The hotspot has no password yet", &[]))?;
        println!("{found}");
        return Ok(());
    }
    let asked = teller.secret(&t("The hotspot's new password", &[]));
    hotspot.set_password(&asked.ok_or(Trouble::Stopped)?)
}

fn code(asked: bool) -> Done {
    let hotspot = Hotspot::open()?;
    let code = hotspot.code()?;
    let (name, password) = (hotspot.name(), hotspot.password().unwrap_or_default());
    if asked {
        println!(
            "{}",
            json!({"name": name, "password": password, "code": digits(&code)})
        );
        return Ok(());
    }
    println!("{}", t("Name      %s", &[&name]));
    println!("{}\n", t("Password  %s", &[&password]));
    for line in halves(&code) {
        match io::stdout().is_terminal() {
            true => println!("\x1b[97;40m{line}\x1b[0m"),
            false => println!("{line}"),
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    log::start("solanum-hotspot");
    words::start("network");
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let teller = Teller {
        events: matches!(args.as_slice(), [_, "--events"]),
    };
    let done = match args.as_slice() {
        [] => show(false),
        ["--json"] => show(true),
        ["on"] | ["on", "--events"] => turn(Some(true), &teller),
        ["off"] | ["off", "--events"] => turn(Some(false), &teller),
        ["toggle"] | ["toggle", "--events"] => turn(None, &teller),
        ["get", key @ ("on" | "name" | "band")] => get(key),
        ["set", "on", "yes"] => turn(Some(true), &teller),
        ["set", "on", "no"] => turn(Some(false), &teller),
        ["set", "name", name] => Hotspot::open()
            .map_err(Trouble::from)
            .and_then(|mut hotspot| hotspot.set_name(name)),
        ["set", "band", band] => Hotspot::open()
            .map_err(Trouble::from)
            .and_then(|mut hotspot| hotspot.set_band(band)),
        ["password"] => password(false, &teller),
        ["password", "-"] => password(true, &teller),
        ["code"] => code(false),
        ["code", "--json"] => code(true),
        ["-h" | "--help"] => {
            print::help(&t(HELP, &[]));
            Ok(())
        }
        _ => {
            print::misused(PROGRAM, &t(HELP, &[]), &args);
            return ExitCode::from(2);
        }
    };
    teller.ending(done.map_err(|trouble| match trouble {
        Trouble::Stopped => None,
        Trouble::Failed(why) => Some(why),
    }))
}
