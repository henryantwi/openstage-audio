//! Looks for the usual reasons why computers do not find or hear each other.

use std::time::{Duration, Instant};

use osa_desk::firewall;
use osa_desk::map::{silent, unique};
use osa_live::{Computer, Desk, Port, adapters, device_id, load_code};
use osa_transport::{DEFAULT_PORT, MIX_PORT, SEND_PORT};

use crate::Result;
use crate::connect::{does_not_answer, print_strangers};

pub fn check() -> Result<()> {
    let mut problems = Vec::new();
    println!("This computer: {}", Computer::load()?.name);
    if let Err(err) = device_id() {
        problems.push(format!("Its identity cannot be read: {err}"));
    }
    let code = load_code();
    match &code {
        Ok(Some(_)) => println!("System code: there is one"),
        Ok(None) => problems.push("It has no system code. Run \"osa pair\".".into()),
        Err(err) => problems.push(format!(
            "Its system code cannot be read, so nothing can connect. Run \"osa pair --new\": {err}"
        )),
    }

    println!("\nNetwork connections:");
    let adapters = adapters();
    let real: Vec<_> = adapters
        .iter()
        .filter(|a| !a.address.is_loopback())
        .collect();
    for adapter in &real {
        let kind = if adapter.wireless { "Wi-Fi" } else { "cable" };
        let speed = adapter.speed / 1_000_000;
        let note = match adapter.broadcast() {
            Some(_) => "",
            None => ", on which computers cannot find each other",
        };
        println!("  {} ({kind}, {speed} Mbit/s{note})", adapter.address);
    }
    if real.is_empty() {
        problems.push("It is not connected to any network.".into());
    }

    println!("\nPrograms that run now:");
    for (port, program) in [
        (DEFAULT_PORT, "a DAW with the OpenStage Audio device"),
        (MIX_PORT, "osa-listen"),
        (SEND_PORT, "osa-send"),
    ] {
        let used = Port::open(([0, 0, 0, 0], port).into()).is_err();
        let state = if used { "yes" } else { "no" };
        println!("  {program}: {state}");
    }

    println!("\nWindows firewall:");
    let firewall = firewall::check();
    println!(
        "  {}",
        match firewall.open {
            Some(true) => "its ports for OpenStage Audio are open",
            Some(false) => "its ports for OpenStage Audio are not all open",
            None => "its rules cannot be read",
        }
    );
    problems.extend(firewall.problems);

    let key = code.ok().flatten().map(|code| code.key());
    let paired = key.is_some();
    let mut desk = Desk::open(key)?;
    let started = Instant::now();
    desk.run(Duration::from_secs(5), |controller| {
        // Everyone who is there has had several chances to say so by then.
        let long_enough = started.elapsed() > Duration::from_millis(2200);
        long_enough && controller.found().all(|found| !found.records.is_empty())
    });
    let me = device_id().unwrap_or(0);
    let found = desk.controller.found();
    let found = found.filter(|found| found.device_id != me);
    let mut names = unique(found.map(|found| found.name.as_str()));
    if !paired {
        // Without a code, they are all strangers.
        let strangers = desk.controller.strangers();
        names = unique(strangers.iter().map(|stranger| stranger.name.as_str()));
    }
    let names = if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    };
    println!("\nOther computers found: {names}");
    if paired {
        print_strangers(&desk.controller);
    }
    problems.extend(silent(&desk, me).iter().map(|name| does_not_answer(name)));

    println!();
    for problem in &problems {
        println!("PROBLEM: {problem}");
    }
    if problems.is_empty() {
        println!("No problems found on this computer.");
    }
    Ok(())
}
