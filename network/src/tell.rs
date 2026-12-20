use std::process::ExitCode;

use solanum_common::events::{self, Event, Kind};
use solanum_common::words::t;

pub struct Teller {
    pub events: bool,
}

impl Teller {
    pub fn say(&self, kind: Kind, text: &str) {
        match kind {
            _ if self.events => events::send(&Event::new(kind, text)),
            Kind::Warn | Kind::Fail => eprintln!("{text}"),
            _ => println!("{text}"),
        }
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
