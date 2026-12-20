use std::io::{self, IsTerminal};
use std::process::{Command, ExitCode, Stdio};

use solanum_common::events::{self, Answer, Event, Kind};
use solanum_common::words::t;

const ASKER: &str = "systemd-ask-password";

pub struct Teller {
    pub events: bool,
}

fn typed(text: &str) -> Option<String> {
    let asked = Command::new(ASKER)
        .args(["--timeout=0", "--", &format!("{text}:")])
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()
        .ok()?;
    let said = String::from_utf8(asked.stdout).ok()?;
    asked
        .status
        .success()
        .then(|| said.trim_end_matches('\n').to_string())
}

impl Teller {
    pub fn say(&self, kind: Kind, text: &str) {
        match kind {
            _ if self.events => events::send(&Event::new(kind, text)),
            Kind::Warn | Kind::Fail => eprintln!("{text}"),
            _ => println!("{text}"),
        }
    }

    pub fn secret(&self, text: &str) -> Option<String> {
        if self.events {
            return match events::ask(&Event::new(Kind::Password, text)) {
                Answer::Given(secret) => Some(secret),
                Answer::Stopped => None,
            };
        }
        if io::stdin().is_terminal() {
            return typed(text);
        }
        let mut line = String::new();
        io::stdin().read_line(&mut line).ok()?;
        Some(line.trim_end_matches(['\r', '\n']).to_string())
    }

    pub fn stopped(&self) -> bool {
        self.events && events::stopped()
    }

    pub fn ending(&self, done: Result<(), Option<String>>) -> ExitCode {
        match done {
            Ok(()) => return ExitCode::SUCCESS,
            Err(Some(why)) => self.say(Kind::Fail, &why),
            Err(None) => self.say(Kind::Skip, &t("Stopped", &[])),
        }
        ExitCode::FAILURE
    }
}
