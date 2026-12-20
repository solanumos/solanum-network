use std::env;
use std::io::{self, IsTerminal};
use std::process::ExitCode;

use serde_json::json;
use solanum_common::events::Kind;
use solanum_common::log;
use solanum_common::words::{self, t};
use solanum_network::hotspot::{Hotspot, halves};
use solanum_network::nm::Trouble;
use solanum_network::tell::Teller;

const USAGE: &str = "usage: solanum-hotspot [--json]
       solanum-hotspot on|off|toggle [--events]
       solanum-hotspot get on|name|band
       solanum-hotspot set on yes|no
       solanum-hotspot set name NAME
       solanum-hotspot set band auto|2.4|5
       solanum-hotspot password [-]
       solanum-hotspot code [--json]

Shares this computer's wired or mobile connection over Wi-Fi. While it's on, the
Wi-Fi adapter is the hotspot, so this computer leaves its own Wi-Fi network. The
first time, it's named after this computer and gets a password made up for it.
password prints the password; with - it reads a new one from its input, so it's
never on a command line. code draws a code a phone's camera joins with. 2.4 GHz
reaches further, 5 GHz is faster, and auto lets the adapter choose.";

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

fn password(new: bool) -> Done {
    let mut hotspot = Hotspot::open()?;
    if !new {
        let found = hotspot.password();
        let found = found.ok_or_else(|| t("The hotspot has no password yet", &[]))?;
        println!("{found}");
        return Ok(());
    }
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    hotspot.set_password(line.trim_end_matches(['\r', '\n']))
}

fn code(asked: bool) -> Done {
    let hotspot = Hotspot::open()?;
    let code = hotspot.code()?;
    let (name, password) = (hotspot.name(), hotspot.password().unwrap_or_default());
    if asked {
        let line = |row: &Vec<bool>| -> String {
            row.iter()
                .map(|dark| if *dark { '1' } else { '0' })
                .collect()
        };
        let rows: Vec<String> = code.iter().map(line).collect();
        println!(
            "{}",
            json!({"name": name, "password": password, "code": rows})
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

fn usage() -> ExitCode {
    eprintln!("{}", t(USAGE, &[]));
    ExitCode::from(2)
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
        ["password"] => password(false),
        ["password", "-"] => password(true),
        ["code"] => code(false),
        ["code", "--json"] => code(true),
        ["-h" | "--help"] => {
            println!("{}", t(USAGE, &[]));
            Ok(())
        }
        _ => return usage(),
    };
    teller.ending(done.map_err(|trouble| match trouble {
        Trouble::Stopped => None,
        Trouble::Failed(why) => Some(why),
    }))
}
