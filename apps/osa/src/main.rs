//! Connects the computers of an OpenStage Audio system, and shows how they are doing.

mod autostart;
mod check;
mod connect;
mod map;
mod pair;

use std::error::Error;
use std::io::{BufRead, Write};
use std::process::ExitCode;

use osa_live::Computer;
use osa_protocol::{MAX_NAME_LEN, name_is_valid};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "\
Connects the computers of an OpenStage Audio system.

Start here, on each computer:
  osa pair                   Let this computer join the others, with a system code

Then, on any of them:
  osa list                   Show all computers, and who hears whom
  osa connect                Choose what a computer plays. It remembers that
  osa disconnect             Make a computer play nothing

With names instead of questions:
  osa connect <source> <destination>      For example: osa connect stage studio
  osa disconnect <destination>

This computer:
  osa name <new name>        Change what the others call it
  osa lock, osa unlock       Stop others from changing its connections, or let them
  osa code                   Show the system code, to type it in elsewhere
  osa pair --new             Replace the system code
  osa check                  Look for problems with the network and the firewall
  osa autostart <program>    Start a program with Windows, such as:
                             osa autostart osa-send --device wing --host asio
  osa autostart off          Stop doing that";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &[String]) -> Result<()> {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match arguments.as_slice() {
        [] | ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        ["pair"] => pair::pair(false),
        ["pair", "--new"] => pair::pair(true),
        ["code"] => pair::show(),
        ["list"] => connect::list(),
        ["connect"] => connect::connect(None, None),
        ["connect", source, destination] => connect::connect(Some(source), Some(destination)),
        ["disconnect"] => connect::disconnect(None),
        ["disconnect", destination] => connect::disconnect(Some(destination)),
        ["name", name] => rename(name),
        ["lock"] => lock(true),
        ["unlock"] => lock(false),
        ["check"] => check::check(),
        ["autostart"] => autostart::show(),
        ["autostart", "off"] => autostart::off(),
        ["autostart", program, options @ ..] => autostart::on(program, options),
        _ => Err(format!("this is not something osa can do\n\n{USAGE}").into()),
    }
}

fn rename(name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() || !name_is_valid(name) || name.contains(['/', '#']) {
        return Err(format!(
            "a name has 1 to {MAX_NAME_LEN} letters, without / and #. \
             Put it in quotes if it has spaces"
        )
        .into());
    }
    let mut computer = Computer::load()?;
    computer.name = name.to_owned();
    computer.save()?;
    println!("This computer is now called {name}.");
    Ok(())
}

fn lock(locked: bool) -> Result<()> {
    let mut computer = Computer::load()?;
    computer.locked = locked;
    computer.save()?;
    if locked {
        println!("Locked. What this computer plays cannot be changed until \"osa unlock\".");
    } else {
        println!("Unlocked. Any computer with the system code can change what this one plays.");
    }
    Ok(())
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
