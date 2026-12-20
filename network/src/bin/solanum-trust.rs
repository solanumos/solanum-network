use std::env;
use std::process::ExitCode;

use serde_json::json;
use solanum_common::events::Kind;
use solanum_common::log;
use solanum_common::words::{self, t};
use solanum_network::tell::Teller;
use solanum_network::trust::Network;

const USAGE: &str = "usage: solanum-trust [--json]
       solanum-trust on|off [--events]
       solanum-trust get
       solanum-trust set yes|no

Says whether the network you're on is one you trust, or marks it. On a trusted
network, LocalSend, KDE Connect and what you share can be reached through the
firewall; on any other they can't. An open Wi-Fi network can't be trusted, nor a
laptop's cable.";

fn show(asked: bool) -> Result<(), String> {
    let network = Network::here();
    if asked {
        let (name, trusted, why) = match &network {
            Ok(network) => (
                Some(network.name()),
                network.trusted(),
                network.trustable().err(),
            ),
            Err(why) => (None, false, Some(why.clone())),
        };
        println!(
            "{}",
            json!({"network": name, "trusted": trusted, "trustable": why.is_none(), "why": why})
        );
        return Ok(());
    }
    let network = network?;
    let name = network.name();
    match network.trusted() {
        true => println!("{}", t("%s is trusted", &[&name])),
        false => println!("{}", t("%s isn't trusted", &[&name])),
    }
    Ok(())
}

fn get() -> Result<(), String> {
    let yes = Network::here()?.trusted();
    println!("{}", if yes { "yes" } else { "no" });
    Ok(())
}

fn mark(yes: bool, teller: &Teller) -> Result<(), String> {
    let words = Network::here()?.trust(yes)?;
    teller.say(Kind::Ok, &words);
    Ok(())
}

fn main() -> ExitCode {
    log::start("solanum-trust");
    words::start("network");
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let teller = Teller {
        events: matches!(args.as_slice(), [_, "--events"]),
    };
    let done = match args.as_slice() {
        [] => show(false),
        ["--json"] => show(true),
        ["get"] => get(),
        ["on"] | ["on", "--events"] | ["set", "yes"] => mark(true, &teller),
        ["off"] | ["off", "--events"] | ["set", "no"] => mark(false, &teller),
        ["-h" | "--help"] => {
            println!("{}", t(USAGE, &[]));
            Ok(())
        }
        _ => {
            eprintln!("{}", t(USAGE, &[]));
            return ExitCode::from(2);
        }
    };
    teller.ending(done.map_err(Some))
}
