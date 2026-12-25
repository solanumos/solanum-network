use std::env;
use std::io::{self, IsTerminal};
use std::process::ExitCode;

use serde_json::json;
use solanum_common::events::Kind;
use solanum_common::words::{self, t};
use solanum_common::{log, print};
use solanum_network::nm::{Nm, Trouble};
use solanum_network::tell::Teller;
use solanum_network::vpn::{self, Vpn};

const PROGRAM: &str = "solanum-vpn";
const HELP: &str = "\
solanum-vpn: add a VPN from its file, and connect it

Usage: solanum-vpn [COMMAND]

  list                    your VPNs, which is what no command does too
  add FILE...             add one from a WireGuard file (.conf) or an OpenVPN
                          file (.ovpn)
  connect NAME            connect it
  disconnect NAME         and disconnect it
  remove NAME             forget it
  auto NAME | none        the one WireGuard VPN that connects by itself

For other programs
  --json                  list as JSON
  --events                add, connect, disconnect and remove as they go

NAME is the VPN's name, or its ID from list --json.";

type Done = Result<(), Trouble>;

fn words_of(one: &Vpn) -> String {
    let state = match one.state() {
        "on" => t("connected", &[]),
        "connecting" => t("connecting", &[]),
        _ => t("not connected", &[]),
    };
    let kind = one.kind();
    match one.wireguard() && one.automatic() {
        true => t("%s, %s, connects on its own", &[&kind, &state]),
        false => format!("{kind}, {state}"),
    }
}

fn list(asked: bool) -> Done {
    let all = vpn::all(&Nm::open()?)?;
    if asked {
        let one = |one: &Vpn| {
            json!({
                "id": one.id(),
                "name": one.name(),
                "kind": one.kind(),
                "state": one.state(),
                "auto": one.automatic(),
                "words": words_of(one),
            })
        };
        let all: Vec<_> = all.iter().map(one).collect();
        println!("{}", json!({"vpns": all}));
        return Ok(());
    }
    if all.is_empty() {
        let none = "No VPN is set up. solanum-vpn add FILE takes a WireGuard or an OpenVPN file";
        println!("{}", t(none, &[]));
    }
    let rows: Vec<_> = all.iter().map(|one| (one.name(), words_of(one))).collect();
    print::pairs(0, &rows);
    Ok(())
}

fn add(files: &[&str], teller: &Teller) -> Done {
    let nm = Nm::open()?;
    let mut refused = Vec::new();
    for file in files {
        match vpn::add(&nm, file) {
            Ok(one) => {
                let words = "%s is added, a %s VPN. It isn't connected yet";
                teller.say(Kind::Ok, &t(words, &[&one.name(), &one.kind()]));
            }
            Err(why) => refused.push(why),
        }
    }
    let Some((last, others)) = refused.split_last() else {
        return Ok(());
    };
    if !others.is_empty() {
        teller.say(Kind::Fail, &t("Not every VPN was added", &[]));
        for why in others {
            teller.say(Kind::Fail, why);
        }
    }
    Err(last.clone().into())
}

fn change(act: &str, name: &str, teller: &Teller) -> Done {
    let nm = Nm::open()?;
    let one = vpn::find(&nm, name)?;
    let name = one.name();
    let words = match act {
        "connect" => {
            let kind = match teller.events || !io::stdin().is_terminal() {
                true => Kind::Busy,
                false => Kind::Text,
            };
            teller.say(kind, &t("Connecting to %s", &[&name]));
            vpn::connect(&nm, &one, || teller.stopped())?;
            t("Connected to %s", &[&name])
        }
        "disconnect" => {
            vpn::disconnect(&nm, &one)?;
            t("%s isn't connected any more", &[&name])
        }
        _ => {
            vpn::remove(&nm, &one)?;
            t("%s is removed", &[&name])
        }
    };
    teller.say(Kind::Ok, &words);
    Ok(())
}

fn auto(name: &str) -> Done {
    let nm = Nm::open()?;
    if name == "none" {
        vpn::choose(&nm, None)?;
        println!("{}", t("No VPN connects on its own now", &[]));
        return Ok(());
    }
    let one = vpn::find(&nm, name)?;
    if !one.wireguard() {
        let only = "%s isn't a WireGuard VPN, and only those can connect on their own";
        return Err(t(only, &[&one.name()]).into());
    }
    vpn::choose(&nm, Some(&one))?;
    let words = "%s connects on its own now, whenever there's a network";
    print::line(0, &t(words, &[&one.name()]));
    Ok(())
}

fn main() -> ExitCode {
    log::start("solanum-vpn");
    words::start("network");
    let args: Vec<String> = env::args().skip(1).collect();
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    let teller = Teller::new(args.last() == Some(&"--events"));
    if teller.events {
        args.pop();
    }
    let done = match args.as_slice() {
        [] | ["list"] if !teller.events => list(false),
        ["--json"] | ["list", "--json"] if !teller.events => list(true),
        ["add", files @ ..] if !files.is_empty() => add(files, &teller),
        [act @ ("connect" | "disconnect" | "remove"), name] => change(act, name, &teller),
        ["auto", name] if !teller.events => auto(name),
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
