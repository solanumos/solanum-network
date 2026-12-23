use std::env;
use std::io::{self, IsTerminal};
use std::process::ExitCode;

use serde_json::{Value, json};
use solanum_common::events::Kind;
use solanum_common::status::Status;
use solanum_common::words::{self, t};
use solanum_common::{log, print};
use solanum_network::check;
use solanum_network::code::{digits, halves};
use solanum_network::join::{self, Joining, Login, Method};
use solanum_network::nm::{Nm, Trouble};
use solanum_network::tell::Teller;
use solanum_network::wifi::{self, Network};

const PROGRAM: &str = "solanum-wifi";
const HELP: &str = "\
solanum-wifi: the networks you've saved, and the cable

Usage: solanum-wifi [COMMAND]

Look
  known                   the saved networks, which is what no command does too
  details [ID | cable]    what's known of one
  check                   whether the connection works, and what to do if not
  code [ID]               draw a code a phone's camera joins with

Join and leave
  hidden NAME             join a network that doesn't show its name
  sign-in NAME USER peap | ttls [hidden] [unchecked]
                          join one that takes a username; cable is a NAME too
  sign-out                the cable doesn't sign in any more
  forget ID               forget a saved network
  reset                   forget every Wi-Fi network, and put the cable's
                          settings back; VPNs stay

Change a saved one
  get ID KEY              what's set
  set ID auto yes | no    join it when it's in range
  set ID priority NUMBER  of several in range, the highest is joined
  set ID private off | fixed | changing
                          hide the Wi-Fi card's own address from it
  set ID metered auto | on | off
                          the automatic updates wait on a metered network
  set ID address auto | ADDRESS/MASK [ROUTER]
  set ID dns auto | ADDRESSES
  set ID search none | DOMAINS

For other programs
  --json                  known, details, code and check as JSON
  --events                hidden, sign-in and sign-out as they go

ID is the network's, from known --json. Without one it's the network you're
on. Passwords are read from the terminal or the input, so they're never on a
command line. unchecked doesn't check the network's certificate, so another
network with that name could read your password.";

type Done = Result<ExitCode, Trouble>;

fn yes_no(yes: bool) -> &'static str {
    if yes { "yes" } else { "no" }
}

fn known(asked: bool) -> Done {
    let all = wifi::known(&Nm::open()?)?;
    if asked {
        let one = |one: &Network| {
            json!({
                "id": one.id(),
                "name": one.name(),
                "active": one.on(),
                "auto": one.saved.automatic(),
                "priority": one.priority(),
            })
        };
        let all: Vec<Value> = all.iter().map(one).collect();
        println!("{}", json!({"networks": all}));
        return Ok(ExitCode::SUCCESS);
    }
    if all.is_empty() {
        println!("{}", t("No network is saved", &[]));
    }
    let state = |one: &Network| match (one.on(), one.saved.automatic()) {
        (true, _) => t("connected", &[]),
        (false, true) => t("joined when it's in range", &[]),
        (false, false) => t("joined only when you ask", &[]),
    };
    let rows: Vec<_> = all.iter().map(|one| (one.name(), state(one))).collect();
    print::pairs(0, &rows);
    Ok(ExitCode::SUCCESS)
}

fn value(one: &Network, key: &str) -> Option<String> {
    Some(match key {
        "auto" => yes_no(one.saved.automatic()).to_string(),
        "priority" => one.priority().to_string(),
        "private" => one.private().to_string(),
        "metered" => one.metered().to_string(),
        "address" => [one.address(), one.router()].join(" ").trim().to_string(),
        "dns" => one.names().join(", "),
        "search" => one.domains().join(", "),
        _ => return None,
    })
}

fn details(word: &str, asked: bool) -> Done {
    let nm = Nm::open()?;
    let one = wifi::find(&nm, word)?;
    let facts = one.facts(&nm)?;
    if !asked {
        print::strong(&one.name());
        let facts = facts.into_iter().map(|fact| (fact.label, fact.value));
        print::pairs(2, &facts.collect::<Vec<_>>());
        return Ok(ExitCode::SUCCESS);
    }
    let fact = |fact: &wifi::Fact| json!({"label": fact.label, "value": fact.value});
    let facts: Vec<Value> = facts.iter().map(fact).collect();
    println!(
        "{}",
        json!({
            "id": one.id(),
            "name": one.name(),
            "kind": if one.cable() { "cable" } else { "wifi" },
            "active": one.on(),
            "auto": one.saved.automatic(),
            "priority": one.priority(),
            "private": one.private(),
            "metered": one.metered(),
            "login": one.login(),
            "address": one.address(),
            "router": one.router(),
            "dns": one.names(),
            "search": one.domains(),
            "hidden": one.hidden(),
            "shareable": one.shareable(),
            "facts": facts,
        })
    );
    Ok(ExitCode::SUCCESS)
}

fn get(id: &str, key: &str) -> Option<Done> {
    let read = || {
        let one = wifi::find(&Nm::open()?, id)?;
        println!("{}", value(&one, key).unwrap_or_default());
        Ok(ExitCode::SUCCESS)
    };
    let keys = [
        "auto", "priority", "private", "metered", "address", "dns", "search",
    ];
    keys.contains(&key).then(read)
}

fn set(id: &str, key: &str, value: &str) -> Option<Done> {
    let write = || {
        let nm = Nm::open()?;
        let one = wifi::find(&nm, id)?;
        match key {
            "auto" => one.set_auto(&nm, value == "yes")?,
            "priority" => one.set_priority(&nm, value)?,
            "private" => one.set_private(&nm, value)?,
            "metered" => one.set_metered(&nm, value)?,
            "address" => one.set_address(&nm, value)?,
            "dns" => one.set_names(&nm, value)?,
            _ => one.set_domains(&nm, value)?,
        }
        Ok(ExitCode::SUCCESS)
    };
    let known = match key {
        "auto" => ["yes", "no"].contains(&value),
        "priority" | "private" | "metered" | "address" | "dns" | "search" => !value.is_empty(),
        _ => false,
    };
    known.then(write)
}

fn hidden(name: &str, teller: &Teller) -> Done {
    let joining = Joining {
        name: name.to_string(),
        hidden: true,
        login: None,
    };
    joining.check()?;
    let question = t("The password for %s, or nothing if it has none", &[&name]);
    let password = teller.secret(&question).ok_or(Trouble::Stopped)?;
    teller.say(Kind::Busy, &t("Joining %s", &[&name]));
    join::join(&Nm::open()?, &joining, &password, || teller.stopped())?;
    teller.say(Kind::Ok, &t("Joined %s", &[&name]));
    Ok(ExitCode::SUCCESS)
}

fn sign_in(name: &str, login: Login, hidden: bool, teller: &Teller) -> Done {
    let cable = name == "cable";
    let user = login.user.clone();
    let password = teller
        .secret(&t("The password of %s", &[&user]))
        .filter(|password| !password.is_empty());
    let password = password.ok_or(Trouble::Stopped)?;
    let nm = Nm::open()?;
    teller.say(Kind::Busy, &t("Signing in as %s", &[&user]));
    if cable {
        join::sign_in(&nm, &login, &password, || teller.stopped())?;
        teller.say(Kind::Ok, &t("The cable signs in as %s", &[&user]));
        return Ok(ExitCode::SUCCESS);
    }
    let joining = Joining {
        name: name.to_string(),
        hidden,
        login: Some(login),
    };
    join::join(&nm, &joining, &password, || teller.stopped())?;
    teller.say(Kind::Ok, &t("Joined %s", &[&name]));
    Ok(ExitCode::SUCCESS)
}

fn login(user: &str, method: &str, more: &[&str]) -> Option<(Login, bool)> {
    let known = more
        .iter()
        .all(|word| ["hidden", "unchecked"].contains(word));
    let login = Login {
        user: user.to_string(),
        method: Method::named(method)?,
        proven: !more.contains(&"unchecked"),
    };
    (known && !user.is_empty()).then(|| (login, more.contains(&"hidden")))
}

fn sign_out(teller: &Teller) -> Done {
    join::sign_out(&Nm::open()?)?;
    teller.say(Kind::Ok, &t("The cable doesn't sign in any more", &[]));
    Ok(ExitCode::SUCCESS)
}

fn forget(id: &str) -> Done {
    let nm = Nm::open()?;
    let one = wifi::find(&nm, id)?;
    one.forget(&nm)?;
    println!("{}", t("%s is forgotten", &[&one.name()]));
    Ok(ExitCode::SUCCESS)
}

fn code(id: &str, asked: bool) -> Done {
    let nm = Nm::open()?;
    let one = wifi::find(&nm, id)?;
    let code = one.code(&nm)?;
    if asked {
        println!("{}", json!({"name": one.name(), "code": digits(&code)}));
        return Ok(ExitCode::SUCCESS);
    }
    let holds = "A phone's camera joins %s from this code. It holds the password";
    println!("{}\n", t(holds, &[&one.name()]));
    for line in halves(&code) {
        match io::stdout().is_terminal() {
            true => println!("\x1b[97;40m{line}\x1b[0m"),
            false => println!("{line}"),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn word(status: Status) -> &'static str {
    match status {
        Status::Pass => "pass",
        Status::Fail => "fail",
        Status::Warn => "warn",
        Status::Running => "running",
        Status::NotRun => "skip",
    }
}

fn look(asked: bool) -> Done {
    let found = check::all(&Nm::open()?);
    let failed = found.iter().any(|one| one.status == Status::Fail);
    if asked {
        let one = |one: &check::Finding| json!({"status": word(one.status), "text": one.text, "fix": one.fix});
        let all: Vec<Value> = found.iter().map(one).collect();
        println!("{}", json!({"findings": all}));
    } else {
        for one in &found {
            if print::lit() {
                print::listed(one.status, &one.text);
                if !one.fix.is_empty() {
                    print::line(print::under(), &one.fix);
                }
                continue;
            }
            println!("{:<4}  {}", word(one.status).to_uppercase(), one.text);
            if !one.fix.is_empty() {
                println!("      {}", one.fix);
            }
        }
    }
    Ok(match failed {
        true => ExitCode::FAILURE,
        false => ExitCode::SUCCESS,
    })
}

fn reset() -> Done {
    let words = match wifi::reset(&Nm::open()?)? {
        0 => t(
            "No Wi-Fi network was saved; the cable's settings start again",
            &[],
        ),
        1 => t(
            "1 Wi-Fi network is forgotten; the cable's settings start again",
            &[],
        ),
        many => t(
            "%d Wi-Fi networks are forgotten; the cable's settings start again",
            &[&many],
        ),
    };
    println!("{words}");
    Ok(ExitCode::SUCCESS)
}

fn eventful(args: &[&str], teller: &Teller) -> Option<Done> {
    match args {
        ["hidden", name] => Some(hidden(name, teller)),
        ["sign-in", name, user, method, more @ ..] => {
            let (login, hidden) = login(user, method, more)?;
            Some(sign_in(name, login, hidden, teller))
        }
        ["sign-out"] => Some(sign_out(teller)),
        _ => None,
    }
}

fn plain(args: &[&str]) -> Option<Done> {
    Some(match args {
        [] | ["known"] => known(false),
        ["--json"] | ["known", "--json"] => known(true),
        ["details"] => details("", false),
        ["details", "--json"] => details("", true),
        ["details", word] => details(word, false),
        ["details", word, "--json"] => details(word, true),
        ["get", id, key] => return get(id, key),
        ["set", id, key, values @ ..] => return set(id, key, &values.join(" ")),
        ["forget", id] if !id.is_empty() => forget(id),
        ["code"] => code("", false),
        ["code", "--json"] => code("", true),
        ["code", id] => code(id, false),
        ["code", id, "--json"] => code(id, true),
        ["check"] => look(false),
        ["check", "--json"] => look(true),
        ["reset"] => reset(),
        ["-h" | "--help"] => {
            print::help(&t(HELP, &[]));
            Ok(ExitCode::SUCCESS)
        }
        _ => return None,
    })
}

fn main() -> ExitCode {
    log::start("solanum-wifi");
    words::start("network");
    let args: Vec<String> = env::args().skip(1).collect();
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    let teller = Teller {
        events: args.last() == Some(&"--events"),
    };
    let done = match teller.events {
        true => {
            args.pop();
            eventful(&args, &teller)
        }
        false => eventful(&args, &teller).or_else(|| plain(&args)),
    };
    let Some(done) = done else {
        print::misused(PROGRAM, &t(HELP, &[]), &args);
        return ExitCode::from(2);
    };
    match done {
        Ok(code) => code,
        Err(Trouble::Stopped) => teller.ending(Err(None)),
        Err(Trouble::Failed(why)) => teller.ending(Err(Some(why))),
    }
}
