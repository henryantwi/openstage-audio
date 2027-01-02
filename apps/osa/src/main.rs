//! Connects the computers of an OpenStage Audio system, and shows how they are doing.

mod check;
mod connect;
mod logs;
mod pair;
mod setup;
mod window;

use std::io::{BufRead, Write};
use std::process::ExitCode;

use osa_desk::{Change, Result, autostart, number_of};
use osa_live::Computer;
use serde::Serialize;
use serde_json::json;

use connect::{change, pick_computer, pick_destination, pick_source};

const USAGE: &str = "\
Connects the computers of an OpenStage Audio system.

Start here, on each computer:
  osa pair                   Let this computer join the others, with a system code

Then, on any of them:
  osa list                   Show all computers, and who hears whom
  osa status [seconds]       Watch for 3 seconds or longer, and show what is wrong
  osa connect                Choose what a computer plays. It remembers that
  osa disconnect             Make a computer play nothing

With names instead of questions:
  osa connect <source> <destination>      For example: osa connect stage studio
  osa disconnect <destination>

Single channels:
  osa patch <destination>                 Show which channel plays which
  osa patch <destination> 1=5 3-8=17-22   Input 1 plays channel 5, and so on. Off: 2=off
  osa patch <destination> straight        Input 1 plays channel 1, and so on
  osa label <source> <channel> <name>...  Name a channel, and the ones after it
  osa delay <destination> <ms>            Change how long it waits for late audio

Everything at once:
  osa setup save <name>      Save how everything is connected now
  osa setup apply <name>     Bring that back
  osa setup list, osa setup show <name>, osa setup delete <name>

A computer, which is this one unless you name another:
  osa name <new name> [computer]          Change what the others call it
  osa lock [computer], osa unlock [computer]
                             Stop anyone from changing it by accident, or allow it again
  osa code                   Show the system code, to type it in elsewhere
  osa pair --new             Replace the system code
  osa check                  Look for problems with the network and the firewall
  osa logs                   Show what happened. Options: osa logs --help
  osa autostart <program>    Start a program with Windows, such as:
                             osa autostart osa-send --device wing --host asio
  osa autostart off          Stop doing that

The windows:
  osa controller, osa soundcard           Open them. More: osa controller --help

For scripts, --json makes list, status, logs and all changes answer with JSON.";

/// Says things to people, or to programs.
#[derive(Clone, Copy)]
pub struct Out {
    pub json: bool,
}

impl Out {
    /// Something that only people want to know.
    pub fn say(self, text: &str) {
        if !self.json {
            println!("{text}");
        }
    }

    /// The result of a change.
    pub fn done(self, text: &str) -> Result<()> {
        if self.json {
            return self.data(&json!({"ok": true, "message": text}));
        }
        println!("{text}.");
        Ok(())
    }

    pub fn data(self, data: &impl Serialize) -> Result<()> {
        println!("{}", serde_json::to_string_pretty(data)?);
        Ok(())
    }
}

fn main() -> ExitCode {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let json = arguments.iter().any(|argument| argument == "--json");
    arguments.retain(|argument| argument != "--json");
    match run(Out { json }, &arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if json {
                println!("{:#}", json!({"ok": false, "message": err.to_string()}));
            } else {
                eprintln!("error: {err}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run(out: Out, arguments: &[String]) -> Result<()> {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments.as_slice() {
        [] | ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["pair"] => pair::pair(false),
        ["pair", "--new"] => pair::pair(true),
        ["code"] => pair::show(),
        ["list"] => connect::list(out),
        ["status"] => connect::status(out, 3),
        ["status", seconds] => connect::status(out, seconds.parse()?),
        ["connect"] => connect::connect(out, None, None),
        ["connect", source, destination] => connect::connect(out, Some(source), Some(destination)),
        ["disconnect"] => connect::disconnect(out, None),
        ["disconnect", destination] => connect::disconnect(out, Some(destination)),
        ["patch", destination, changes @ ..] => connect::patch(out, destination, changes),
        ["label", source, channel, names @ ..] if !names.is_empty() => {
            let first = number_of(channel)?.ok_or("channels start at 1")?;
            let names = names.iter().map(|name| name.trim().to_owned()).collect();
            change(out, |view| {
                let source = pick_source(view, Some(source))?.id;
                Ok(Change::names(source, first, names))
            })
        }
        ["delay", destination, delay] => {
            let delay_ms = delay.trim_end_matches("ms").trim().parse()?;
            change(out, |view| {
                let destination = pick_destination(view, Some(destination))?.id;
                Ok(vec![Change::Delay {
                    destination,
                    delay_ms,
                }])
            })
        }
        ["name", name] => rename(out, name),
        ["name", name, computer] => change(out, |view| {
            Ok(vec![Change::Rename {
                device: pick_computer(view, computer)?,
                name: (*name).to_owned(),
            }])
        }),
        ["lock"] => lock(out, true),
        ["unlock"] => lock(out, false),
        [what @ ("lock" | "unlock"), computer] => change(out, |view| {
            Ok(vec![Change::Lock {
                device: pick_computer(view, computer)?,
                locked: *what == "lock",
            }])
        }),
        ["setup"] | ["setup", "list"] => setup::list(out),
        ["setup", "save", name] => setup::save(out, name),
        ["setup", "apply", name] => setup::apply(out, name),
        ["setup", "show", name] => setup::show(out, name),
        ["setup", "delete", name] => setup::delete(out, name),
        ["check"] => check::check(),
        ["logs", options @ ..] => logs::logs(out, options),
        [
            name @ ("controller" | "soundcard" | "installer"),
            words @ ..,
        ] => window::window(out, name, words),
        ["autostart"] => {
            let lines = autostart::list()?;
            if out.json {
                let show = |(program, line)| json!({"program": program, "command": line});
                return out.data(&lines.into_iter().map(show).collect::<Vec<_>>());
            }
            for (_, line) in &lines {
                println!("Starts with Windows: {line}");
            }
            if lines.is_empty() {
                println!("Nothing of OpenStage Audio starts with Windows.");
            }
            Ok(())
        }
        ["autostart", "off"] => {
            autostart::off()?;
            out.done("Nothing of OpenStage Audio starts with Windows any more")
        }
        ["autostart", program, options @ ..] => {
            let line = autostart::on(program, options)?;
            if out.json {
                return out.done(&line);
            }
            println!("From now on, this starts with Windows:\n  {line}");
            Ok(())
        }
        _ => Err(format!("this is not something osa can do\n\n{USAGE}").into()),
    }
}

/// Needs no network, so it works before anything else does.
fn rename(out: Out, name: &str) -> Result<()> {
    let name = name.trim();
    osa_desk::check_name(name)
        .map_err(|problem| format!("{problem}. Put it in quotes if it has spaces"))?;
    Computer::change(|computer| name.clone_into(&mut computer.name))?;
    out.done(&format!("This computer is now called {name}"))
}

fn lock(out: Out, locked: bool) -> Result<()> {
    Computer::change(|computer| computer.locked = locked)?;
    out.done(if locked {
        "Locked. What this computer plays cannot be changed until \"osa unlock\""
    } else {
        "Unlocked. Any computer with the system code can change what this one plays"
    })
}

/// Asks a question and returns the answer.
fn ask(question: &str) -> Result<String> {
    print!("{question} ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    if std::io::stdin().lock().read_line(&mut answer)? == 0 {
        println!();
        return Err("there was no answer".into());
    }
    Ok(answer.trim().to_owned())
}

fn ask_yes_or_no(question: &str) -> Result<bool> {
    loop {
        match ask(&format!("{question} (y/n)"))?.to_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => println!("Please type y or n."),
        }
    }
}
