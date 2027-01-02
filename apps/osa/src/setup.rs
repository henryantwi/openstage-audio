//! Saves and brings back setups.

use osa_desk::Setup;
use serde_json::json;

use crate::connect::open;
use crate::{Out, Result};

pub fn list(out: Out) -> Result<()> {
    let names = Setup::list()?;
    if out.json {
        return out.data(&names);
    }
    for name in &names {
        println!("{name}");
    }
    if names.is_empty() {
        println!("There are no saved setups yet. To save one: osa setup save \"Sunday service\"");
    }
    Ok(())
}

pub fn save(out: Out, name: &str) -> Result<()> {
    let (_, view) = open(out)?;
    let setup = Setup::capture(name, &view)?;
    if setup.connections.is_empty() {
        return Err("nothing that plays is there now, so there is nothing to save".into());
    }
    let replaces = Setup::list()?.contains(&setup.name);
    setup.save()?;
    let what = if replaces { "Replaced" } else { "Saved" };
    let count = setup.connections.len();
    out.done(&format!(
        "{what} the setup {}, with {count} connections",
        setup.name
    ))
}

pub fn show(out: Out, name: &str) -> Result<()> {
    let setup = Setup::load(name)?;
    if out.json {
        return out.data(&setup);
    }
    for connection in &setup.connections {
        let source = connection.source_name.as_deref().unwrap_or("nothing");
        let patched = if connection.patch.is_empty() {
            ""
        } else {
            ", patched"
        };
        let delay = connection
            .delay_ms
            .map(|ms| format!(", {ms} ms waiting time"));
        let delay = delay.unwrap_or_default();
        println!(
            "{} plays {source}{patched}{delay}",
            connection.destination_name
        );
    }
    for names in &setup.channel_names {
        let named = names.names.iter().filter(|name| !name.is_empty()).count();
        println!("{} has {named} channel names", names.source_name);
    }
    Ok(())
}

pub fn apply(out: Out, name: &str) -> Result<()> {
    let setup = Setup::load(name)?;
    let (mut director, view) = open(out)?;
    let plan = setup.plan(&view);
    let mut problems = plan.problems;
    let mut done = Vec::new();
    for change in plan.changes {
        match director.change(change) {
            Ok(text) => done.push(text),
            Err(problem) => problems.push(problem.to_string()),
        }
    }
    let complete = problems.is_empty();
    if out.json {
        let message = if complete {
            "the setup is in place"
        } else {
            "parts are missing"
        };
        out.data(&json!({
            "ok": complete, "message": message, "done": done, "problems": problems
        }))?;
    } else {
        for line in &done {
            println!("{line}.");
        }
        for problem in &problems {
            println!("PROBLEM: {problem}.");
        }
        if complete && done.is_empty() {
            println!("Everything is like that already.");
        }
    }
    if complete {
        out.say(&format!("{} is in place.", setup.name));
        Ok(())
    } else if out.json {
        std::process::exit(1)
    } else {
        Err(format!("not all of {} is in place", setup.name).into())
    }
}

pub fn delete(out: Out, name: &str) -> Result<()> {
    Setup::delete(name)?;
    out.done(&format!("Deleted the setup {name}"))
}
