use std::env;
use std::process::ExitCode;

use serde_json::json;
use solanum_common::log;
use solanum_common::words::{self, t};
use solanum_network::phone::{self, Act, Phones};
use solanum_network::tell::Teller;

const USAGE: &str = "usage: solanum-phone [--json]
       solanum-phone ring|clipboard|pair|accept|cancel|unpair PHONE
       solanum-phone send PHONE FILE...
       solanum-phone get clipboard
       solanum-phone set clipboard yes|no
       solanum-phone wake

Your phones, through KDE Connect: the paired ones and the ones in reach. ring makes
one ring, clipboard sends it what you copied last, pair asks it to pair, accept says
yes when the phone asked, cancel says no or takes a request back, and unpair forgets
it. set clipboard shares what you copy with every paired phone. wake starts KDE
Connect. PHONE is the ID from --json. A phone reaches this computer only on a network
you trust: see solanum-trust.";

type Done = Result<(), String>;

fn show(asked: bool) -> Done {
    if asked {
        let phones = Phones::open();
        let all = phones.as_ref().map_or(Vec::new(), Phones::all);
        let all: Vec<_> = all.iter().map(phone::Phone::json).collect();
        let running = phones.is_ok_and(|phones| phones.running());
        println!(
            "{}",
            json!({"installed": phone::installed(), "running": running, "phones": all})
        );
        return Ok(());
    }
    let phones = Phones::open()?;
    if !phones.running() {
        println!("{}", t("KDE Connect isn't running", &[]));
        return Ok(());
    }
    let all = phones.all();
    if all.is_empty() {
        println!("{}", t("No phone is paired or in reach", &[]));
    }
    for one in all {
        let state = match (one.paired, one.reachable) {
            (true, true) => t("paired, in reach", &[]),
            (true, false) => t("paired, out of reach", &[]),
            (false, _) => t("not paired", &[]),
        };
        let battery = one.battery.map(|battery| t(", battery %d%%", &[&battery]));
        println!("{}: {state}{}", one.name, battery.unwrap_or_default());
    }
    Ok(())
}

fn send(id: &str, files: &[&str]) -> Done {
    let phones = Phones::open()?;
    files.iter().try_for_each(|file| phones.send(id, file))
}

fn get() -> Done {
    let shares = Phones::open()?.shares_clipboard();
    let shares = shares.ok_or_else(|| t("No phone is paired here", &[]))?;
    println!("{}", if shares { "yes" } else { "no" });
    Ok(())
}

fn act(word: &str, id: &str) -> Option<Done> {
    let act = Act::named(word)?;
    Some(Phones::open().and_then(|phones| phones.act(id, act)))
}

fn usage() -> ExitCode {
    eprintln!("{}", t(USAGE, &[]));
    ExitCode::from(2)
}

fn main() -> ExitCode {
    log::start("solanum-phone");
    words::start("network");
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.as_slice() {
        [] => show(false),
        ["--json"] => show(true),
        ["wake"] => Phones::open().and_then(|phones| phones.wake()),
        ["get", "clipboard"] => get(),
        ["set", "clipboard", yes @ ("yes" | "no")] => {
            Phones::open().and_then(|phones| phones.share_clipboard(*yes == "yes"))
        }
        ["send", id, files @ ..] if !files.is_empty() => send(id, files),
        ["-h" | "--help"] => {
            println!("{}", t(USAGE, &[]));
            Ok(())
        }
        [word, id] => match act(word, id) {
            Some(done) => done,
            None => return usage(),
        },
        _ => return usage(),
    };
    let teller = Teller { events: false };
    teller.ending(done.map_err(Some))
}
