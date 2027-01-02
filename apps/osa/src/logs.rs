//! Shows what happened on this computer.

use std::time::Duration;

use chrono::{Local, TimeDelta};
use osa_live::journal::{self, Entry, Follower, Severity};

use crate::{Out, Result};

const USAGE: &str = "\
it is used like this: osa logs [options]
  --minutes <n>      How far to look back. Usually 60
  --problems         Only warnings and errors
  --program <name>   Only one program, such as driver, osa-send or osa-listen
  --event <kind>     Only one kind of event, such as audio-gap
  --follow           Go on, and show new events as they happen
  --folder           Only say where the files are";

pub fn logs(out: Out, options: &[&str]) -> Result<()> {
    let (mut minutes, mut problems, mut follow) = (60, false, false);
    let (mut program, mut event) = (None, None);
    let mut options = options.iter();
    while let Some(&option) = options.next() {
        let mut value = || options.next().copied().ok_or(USAGE);
        match option {
            "--minutes" => minutes = value()?.parse::<u32>().map_err(|_| USAGE)?,
            "--program" => program = Some(value()?),
            "--event" => event = Some(value()?),
            "--problems" => problems = true,
            "--follow" => follow = true,
            "--folder" => {
                println!("{}", journal::folder()?.display());
                return Ok(());
            }
            _ => return Err(USAGE.into()),
        }
    }
    let wanted = |entry: &Entry| {
        (!problems || entry.level > Severity::Info)
            && program.is_none_or(|program| entry.program == program)
            && event.is_none_or(|event| entry.event == event)
    };
    let mut log = Follower::new(Local::now() - TimeDelta::minutes(minutes.into()));
    let any = show(out, &log.read()?, &wanted)?;
    if !any {
        out.say(&format!("Nothing happened in the last {minutes} minutes."));
    }
    if !follow {
        return Ok(());
    }
    loop {
        std::thread::sleep(Duration::from_millis(500));
        show(out, &log.read()?, &wanted)?;
    }
}

/// Returns whether there was anything to show.
fn show(out: Out, entries: &[Entry], wanted: &impl Fn(&Entry) -> bool) -> Result<bool> {
    let mut any = false;
    for entry in entries.iter().filter(|entry| wanted(entry)) {
        any = true;
        if out.json {
            println!("{}", serde_json::to_string(entry)?);
        } else {
            println!("{entry}");
        }
    }
    Ok(any)
}
