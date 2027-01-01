//! Gives computers the code that they share.

use std::time::Duration;

use osa_control::SystemCode;
use osa_live::{Desk, load_code, random_id, save_code};

use crate::{Result, ask, ask_yes_or_no};

const LISTEN: Duration = Duration::from_millis(2500);

pub fn show() -> Result<()> {
    match load_code()? {
        Some(code) => println!(
            "System code: {code}\n\
             Keep it to yourself. Whoever has it can connect to these computers."
        ),
        None => println!("This computer has no system code yet. Run \"osa pair\"."),
    }
    Ok(())
}

pub fn pair(replace: bool) -> Result<()> {
    match load_code() {
        Ok(Some(_)) if !replace => {
            println!("This computer already has a system code.");
            println!("  osa code         shows it, to type it in on another computer");
            println!("  osa pair --new   replaces it");
            return Ok(());
        }
        Ok(_) => {}
        Err(err) => println!("The old system code cannot be read, and is replaced: {err}"),
    }

    println!("Looking for other computers...");
    let mut desk = Desk::open(None)?;
    desk.run(LISTEN, |_| false);
    let (with, without): (Vec<_>, Vec<_>) = desk
        .controller
        .strangers()
        .iter()
        .partition(|other| other.has_key);
    for (others, what) in [(&with, "with a system code"), (&without, "without one yet")] {
        if !others.is_empty() {
            let mut names: Vec<_> = others.iter().map(|other| other.name.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            println!("Found {what}: {}", names.join(", "));
        }
    }
    println!();

    let code = if ask_yes_or_no("Does one of your other computers already have a system code?")? {
        println!("To see it there, run \"osa code\".");
        type_in()?
    } else {
        if !with.is_empty()
            && !ask_yes_or_no(
                "But there is one with a code. If it is yours, it could not connect to \
                 this computer. Make a new code anyway?",
            )?
        {
            return Ok(());
        }
        let bytes: Vec<u8> = [random_id(), random_id()]
            .iter()
            .flat_map(|number| number.to_be_bytes())
            .collect();
        let code = SystemCode::from_bytes(std::array::from_fn(|index| bytes[index]));
        println!("\nThe new system code is:\n\n    {code}\n");
        println!("Now run \"osa pair\" on your other computers, and type it in there.");
        code
    };
    save_code(&code)?;
    println!("Saved. Programs that are running use it within a few seconds.");

    let mut desk = Desk::open(Some(code.key()))?;
    desk.run(LISTEN, |_| false);
    let mut names: Vec<_> = desk
        .controller
        .found()
        .map(|found| found.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    if !names.is_empty() {
        println!("Found with the same code: {}", names.join(", "));
    }
    println!("Next, run \"osa connect\" on any of them.");
    Ok(())
}

fn type_in() -> Result<SystemCode> {
    loop {
        let typed = ask("Type the code:")?;
        match SystemCode::parse(&typed) {
            Ok(code) => return Ok(code),
            Err(err) => println!("{err}"),
        }
    }
}
