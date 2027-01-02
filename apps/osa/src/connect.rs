//! Shows and changes what each computer plays.

use std::time::Duration;

use osa_control::Controller;
use osa_desk::map::{choose, unique};
use osa_desk::{Change, Destination, Director, Source, View};
use osa_live::load_code;
use osa_protocol::SILENT;
use serde_json::json;

use crate::{Out, Result, ask};

/// Time for audio to arrive after connecting.
const WATCH: Duration = Duration::from_secs(8);

/// Everyone on the network, and this computer's own programs even if they are closed.
pub fn open(out: Out) -> Result<(Director, View)> {
    load_code()?.ok_or("this computer has no system code yet. Run \"osa pair\" first")?;
    let mut director = Director::open(1.0)?;
    out.say("Looking for computers...\n");
    director.look();
    let view = director.view();
    if let Some(problem) = &view.problem {
        return Err(problem.clone().into());
    }
    for name in silent(&view) {
        out.say(&format!("{}\n", does_not_answer(name)));
    }
    Ok((director, view))
}

fn silent(view: &View) -> impl Iterator<Item = &str> {
    let silent = view.warnings.iter().filter(|w| w.kind == "no-answer");
    silent.map(|warning| warning.about.as_str())
}

pub fn does_not_answer(name: &str) -> String {
    format!(
        "{name} was found, but does not answer. A firewall is probably in the way: run \
         \"osa check\" on {name}."
    )
}

pub fn print_strangers(controller: &Controller) {
    for (has_key, what) in [
        (
            true,
            "has another system code. Run \"osa pair --new\" there",
        ),
        (false, "has no system code yet. Run \"osa pair\" there"),
    ] {
        let strangers = controller.strangers();
        let strangers = strangers.iter().filter(|s| s.has_key == has_key);
        for name in unique(strangers.map(|stranger| stranger.name.as_str())) {
            println!("{name} was found too, but it {what}.");
        }
    }
}

const NOT_ALL_THERE: &str = "\
Is something missing? A computer only shows up while its OSA program runs.
A DAW counts as closed while its audio device is: in REAPER, press play or click on
its window. An older version does not show up, and neither does an osa-send that was
started with an address. If that is not it, run \"osa check\".";

fn describe(source: &Source) -> String {
    match (source.running, source.channels) {
        (false, _) => "its audio device is not running".into(),
        (true, 1) => "1 channel".into(),
        (true, channels) => format!("{channels} channels"),
    }
}

fn print_sources(view: &View) {
    println!("What can be heard:");
    for (number, source) in view.sources.iter().enumerate() {
        println!("  {}. {}: {}", number + 1, source.name, describe(source));
    }
    if view.sources.is_empty() {
        println!("  nothing");
    }
}

fn print_destinations(view: &View) {
    println!("What can play it:");
    for (number, destination) in view.destinations.iter().enumerate() {
        let patched = if destination.patch.is_empty() {
            ""
        } else {
            ", patched"
        };
        println!(
            "  {}. {}: {}{patched}",
            number + 1,
            destination.name,
            destination.text
        );
    }
    if view.destinations.is_empty() {
        println!("  nothing");
    }
}

pub fn list(out: Out) -> Result<()> {
    let (director, view) = open(out)?;
    if out.json {
        return out.data(&view);
    }
    print_sources(&view);
    println!();
    print_destinations(&view);
    println!();
    director.controller().into_iter().for_each(print_strangers);
    println!("{NOT_ALL_THERE}");
    Ok(())
}

/// How everything is doing, after watching it for a while.
pub fn status(out: Out, seconds: u64) -> Result<()> {
    let (mut director, mut view) = open(out)?;
    out.say(&format!("Watching for {seconds} seconds...\n"));
    let mut next = std::time::Instant::now();
    director.run(Duration::from_secs(seconds), |director| {
        // What is missing only shows when it is compared with a moment ago.
        if next.elapsed() > Duration::from_millis(500) {
            next = std::time::Instant::now();
            view = director.view();
        }
        false
    });
    view = director.view();
    let programs = ["driver", "osa-send", "osa-listen"];
    let programs: Vec<_> = programs
        .into_iter()
        .filter_map(osa_live::report::running)
        .collect();
    if out.json {
        return out.data(&json!({
            "watched_seconds": seconds, "system": view, "programs_here": programs
        }));
    }
    for source in &view.sources {
        println!("{}: {}", source.name, describe(source));
        for listener in &source.listeners {
            println!("    goes to {listener}");
        }
    }
    for destination in &view.destinations {
        println!("{}: {}", destination.name, destination.text);
        if let Some(delay) = destination.delay_ms.filter(|_| destination.is_playing()) {
            println!(
                "    {delay} ms waiting time, {} ms of silence in {} seconds, {} packets late, \
                 {} missing, {} repaired",
                destination.silent_ms,
                destination.played_seconds,
                destination.packets_late,
                destination.packets_missing,
                destination.packets_recovered
            );
        }
    }
    println!();
    for warning in &view.warnings {
        println!("{}. {}.", warning.text, warning.advice);
    }
    if view.warnings.is_empty() {
        println!("No problems right now.");
    }
    Ok(())
}

/// Lets somebody pick from a list that they have just seen, or finds what they named.
fn pick(names: &[&str], named: Option<&str>, question: &str) -> Result<usize> {
    if let Some(named) = named {
        return Ok(choose(names, named)?);
    }
    loop {
        let answer = ask(question)?;
        match answer.parse::<usize>() {
            Ok(number) if (1..=names.len()).contains(&number) => return Ok(number - 1),
            Ok(_) => println!("Please type a number from 1 to {}.", names.len()),
            Err(_) => match choose(names, &answer) {
                Ok(index) => return Ok(index),
                Err(problem) => println!("{problem}"),
            },
        }
    }
}

pub fn pick_destination<'a>(view: &'a View, named: Option<&str>) -> Result<&'a Destination> {
    let names: Vec<_> = view.destinations.iter().map(|d| d.name.as_str()).collect();
    if names.is_empty() {
        return Err(format!("nothing that plays was found.\n\n{NOT_ALL_THERE}").into());
    }
    Ok(&view.destinations[pick(&names, named, "Which one should play? Number:")?])
}

pub fn pick_source<'a>(view: &'a View, named: Option<&str>) -> Result<&'a Source> {
    let names: Vec<_> = view.sources.iter().map(|s| s.name.as_str()).collect();
    if names.is_empty() {
        return Err(format!("nothing that sends audio was found.\n\n{NOT_ALL_THERE}").into());
    }
    Ok(&view.sources[pick(&names, named, "Which one should be heard? Number:")?])
}

pub fn connect(out: Out, source: Option<&str>, destination: Option<&str>) -> Result<()> {
    let (mut director, view) = open(out)?;
    if view.sources.is_empty() && !out.json {
        director.controller().into_iter().for_each(print_strangers);
    }
    if source.is_none() && !view.sources.is_empty() {
        print_sources(&view);
    }
    let source = pick_source(&view, source)?;
    if destination.is_none() {
        println!();
        print_destinations(&view);
    }
    let named = destination;
    let destination = pick_destination(&view, named)?;
    if named.is_none() {
        println!();
    }
    let done = director.change(Change::Connect {
        destination: destination.id,
        source: Some(source.id),
        source_name: None,
        patch: Vec::new(),
        expected_revision: None,
    })?;
    if destination.closed {
        return out.done(&format!("Saved. {done}"));
    }
    out.say(&format!(
        "Connected. {} will remember this.",
        destination.name
    ));
    if !destination.patch.is_empty() {
        out.say("Its old patch is gone: channel 1 plays channel 1, and so on.");
    }
    wait_for_audio(out, &mut director, destination, source)
}

/// That it was saved does not mean that there is anything to hear.
fn wait_for_audio(
    out: Out,
    director: &mut Director,
    destination: &Destination,
    source: &Source,
) -> Result<()> {
    out.say("Waiting for the audio...");
    let now = |director: &mut Director| {
        let view = director.view();
        view.destination(destination.id).cloned()
    };
    // The old connection plays until the new one does, so look a bit longer.
    director.run(Duration::from_millis(1500), |_| false);
    let mut asked = std::time::Instant::now();
    director.run(WATCH, |director| {
        if asked.elapsed() < Duration::from_millis(100) {
            return false;
        }
        asked = std::time::Instant::now();
        now(director).is_some_and(|destination| destination.is_playing())
    });
    let now = now(director);
    let (name, heard) = (&destination.name, &source.name);
    if now.as_ref().is_some_and(Destination::is_playing) {
        return out.done(&format!("It works: {name} is playing {heard}"));
    }
    let now = now.map_or_else(|| "it is gone".to_owned(), |destination| destination.text);
    let advice = if source.running {
        "It keeps trying. If nothing changes, run \"osa check\" on both computers".to_owned()
    } else {
        format!("It starts by itself once the device of {heard} runs")
    };
    out.done(&format!("No audio yet. {name}: {now}. {advice}"))
}

pub fn disconnect(out: Out, destination: Option<&str>) -> Result<()> {
    let (mut director, view) = open(out)?;
    if destination.is_none() {
        print_destinations(&view);
    }
    let destination = pick_destination(&view, destination)?;
    out.done(&director.change(Change::Connect {
        destination: destination.id,
        source: None,
        source_name: None,
        patch: Vec::new(),
        expected_revision: None,
    })?)
}

/// Shows which channel goes where, or changes that.
pub fn patch(out: Out, destination: &str, changes: &[&str]) -> Result<()> {
    let (mut director, view) = open(out)?;
    let destination = pick_destination(&view, Some(destination))?;
    let source = destination.source.and_then(|id| view.source(id));
    if changes.is_empty() {
        return show_patch(out, destination, source);
    }
    let id = destination.source.ok_or_else(|| {
        format!(
            "{} is not connected to anything yet. Run \"osa connect\" first",
            destination.name
        )
    })?;
    let patch = match changes {
        ["straight"] => Vec::new(),
        changes => osa_desk::parse_patch(changes, destination.whole_patch())?,
    };
    let beyond = source
        .filter(|source| source.channels > 0)
        .and_then(|source| {
            let heard = patch.iter().filter(|&&channel| channel != SILENT);
            let highest = heard.max().filter(|&&channel| channel >= source.channels);
            // Straight patches may go on beyond what the source has.
            highest
                .filter(|_| !changes.is_empty())
                .map(|_| source.channels)
        });
    let mut done = director.change(Change::Connect {
        destination: destination.id,
        source: Some(id),
        source_name: destination.source_name.clone(),
        patch,
        expected_revision: None,
    })?;
    if let Some(channels) = beyond {
        done += &format!(". It has {channels} channels, so those above are silent");
    }
    out.done(&done)
}

fn show_patch(out: Out, destination: &Destination, source: Option<&Source>) -> Result<()> {
    let patch = destination.whole_patch();
    if out.json {
        return out.data(destination);
    }
    println!("{}: {}\n", destination.name, destination.text);
    let silent = source.map_or(u16::MAX, |source| source.channels.max(1));
    for (channel, from) in patch.iter().enumerate() {
        let what = match from.filter(|&from| from < silent) {
            None => "is off".to_owned(),
            Some(from) => match source.and_then(|source| source.channel_name(from)) {
                Some(name) => format!("plays {} ({name})", from + 1),
                None => format!("plays {}", from + 1),
            },
        };
        println!("  {:>3} {what}", channel + 1);
    }
    Ok(())
}

/// Makes the same change to something found by its name.
pub fn change(out: Out, make: impl FnOnce(&View) -> Result<Vec<Change>>) -> Result<()> {
    let (mut director, view) = open(out)?;
    let mut done = Vec::new();
    for change in make(&view)? {
        done.push(director.change(change)?);
    }
    done.dedup();
    out.done(&done.join(". "))
}

/// The computer with this name, or this one.
pub fn pick_computer(view: &View, name: &str) -> Result<u64> {
    let names: Vec<_> = view.computers.iter().map(|c| c.name.as_str()).collect();
    if names.is_empty() {
        return Err(format!("no other computers were found.\n\n{NOT_ALL_THERE}").into());
    }
    Ok(view.computers[choose(&names, name)?].device)
}
