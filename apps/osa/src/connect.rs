//! Shows and changes what each computer plays.

use std::time::Duration;

use osa_control::{Connection, Order, Wanted, explain_outcome, place, sink_name};
use osa_live::{
    Computer, Desk, Port, device_id, folder, load_code, load_connection, save_connection,
};
use osa_protocol::{Connect, Outcome, SinkRecord, SinkStatus};
use osa_transport::{DEFAULT_PORT, MIX_PORT};

use crate::map::{Map, Sink, Source, choose, look};
use crate::{Result, ask};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// Time for audio to arrive after connecting.
const WATCH: Duration = Duration::from_secs(8);
/// The DAW's stream and its destination.
const MIX: u16 = 1;
const INPUTS: u16 = 0;
/// This computer's destinations, and the ports of the programs they belong to.
const LOCAL_SINKS: [(u16, u16, u16); 2] = [(INPUTS, DEFAULT_PORT, 48), (1, MIX_PORT, 2)];

fn open() -> Result<Desk> {
    let code = load_code()?;
    let code = code.ok_or("this computer has no system code yet. Run \"osa pair\" first")?;
    Ok(Desk::open(Some(code.key()))?)
}

/// Everyone on the network, and this computer's own programs even if they are closed.
fn look_everywhere(desk: &mut Desk) -> Result<Map> {
    println!("Looking for computers...\n");
    let mut map = look(desk);
    let (me, computer) = (device_id()?, Computer::load()?);
    for (sink_id, port, channels) in LOCAL_SINKS {
        let open = |sink: &Sink| (sink.device_id, sink.record.sink_id) == (me, sink_id);
        // Once it was connected, or else the driver has been used here.
        let file = match sink_id {
            INPUTS => "status.txt".to_owned(),
            _ => format!("connection-{sink_id}.txt"),
        };
        if map.sinks.iter().any(open) || !folder()?.join(file).exists() {
            continue;
        }
        let Ok(connection) = load_connection(sink_id) else {
            continue;
        };
        map.sinks.push(Sink {
            name: place(&computer.name, &sink_name(sink_id)),
            device_id: me,
            port,
            record: SinkRecord {
                sink_id,
                channels,
                status: SinkStatus::Idle,
                reason: Outcome::Ok,
                locked: computer.locked,
                revision: connection.revision,
                wanted: connection.wanted.as_ref().map(|wanted| wanted.stream),
                wanted_name: connection.wanted.map_or_else(String::new, |w| w.name),
            },
            closed: true,
        });
    }
    map.sort();
    Ok(map)
}

fn print_strangers(desk: &Desk) {
    for (has_key, what) in [
        (
            true,
            "has another system code. Run \"osa pair --new\" there",
        ),
        (false, "has no system code yet. Run \"osa pair\" there"),
    ] {
        let strangers = desk.controller.strangers().iter();
        let mut names: Vec<_> = strangers
            .filter(|stranger| stranger.has_key == has_key)
            .map(|stranger| stranger.name.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        for name in names {
            println!("{name} was found too, but it {what}.");
        }
    }
}

const NOT_ALL_THERE: &str = "\
Is something missing? A computer only shows up while its OSA program runs.
A DAW counts as closed while its audio device is: in REAPER, press play or click on
its window. If that is not it, run \"osa check\".";

fn print_sources(map: &Map) {
    println!("What can be heard:");
    for (number, source) in map.sources.iter().enumerate() {
        println!("  {}. {}: {}", number + 1, source.name, source.describe());
    }
    if map.sources.is_empty() {
        println!("  nothing");
    }
}

fn print_sinks(map: &Map) {
    println!("What can play it:");
    for (number, sink) in map.sinks.iter().enumerate() {
        println!("  {}. {}: {}", number + 1, sink.name, map.describe(sink));
    }
    if map.sinks.is_empty() {
        println!("  nothing");
    }
}

pub fn list() -> Result<()> {
    let mut desk = open()?;
    let map = look_everywhere(&mut desk)?;
    print_sources(&map);
    println!();
    print_sinks(&map);
    println!();
    print_strangers(&desk);
    println!("{NOT_ALL_THERE}");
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

fn pick_sink<'a>(map: &'a Map, named: Option<&str>) -> Result<&'a Sink> {
    let names: Vec<_> = map.sinks.iter().map(|sink| sink.name.as_str()).collect();
    if names.is_empty() {
        return Err(format!("nothing that plays was found.\n\n{NOT_ALL_THERE}").into());
    }
    Ok(&map.sinks[pick(&names, named, "Which one should play? Number:")?])
}

pub fn connect(source: Option<&str>, destination: Option<&str>) -> Result<()> {
    let mut desk = open()?;
    let map = look_everywhere(&mut desk)?;
    if map.sources.is_empty() {
        print_strangers(&desk);
        return Err(format!("nothing that sends audio was found.\n\n{NOT_ALL_THERE}").into());
    }
    if source.is_none() {
        print_sources(&map);
    }
    let names: Vec<_> = map.sources.iter().map(|s| s.name.as_str()).collect();
    let source = &map.sources[pick(&names, source, "Which one should be heard? Number:")?];
    if destination.is_none() {
        println!();
        print_sinks(&map);
    }
    let sink = pick_sink(&map, destination)?;
    let same = source.stream.device_id == sink.device_id;
    if same && (source.stream.stream_id, sink.record.sink_id) == (MIX, INPUTS) {
        return Err("that would send the DAW's mix back into its own inputs, which howls".into());
    }
    println!();
    change(&mut desk, sink, Some(source))
}

pub fn disconnect(destination: Option<&str>) -> Result<()> {
    let mut desk = open()?;
    let map = look_everywhere(&mut desk)?;
    if destination.is_none() {
        print_sinks(&map);
    }
    let sink = pick_sink(&map, destination)?;
    change(&mut desk, sink, None)
}

fn change(desk: &mut Desk, sink: &Sink, source: Option<&Source>) -> Result<()> {
    if sink.closed {
        return change_closed(sink, source);
    }
    let order = Order {
        device_id: sink.device_id,
        port: sink.port,
        connect: Connect {
            sink_id: sink.record.sink_id,
            expected_revision: sink.record.revision,
            source: source.map(|source| source.stream),
            name: source.map_or_else(String::new, |source| source.computer.clone()),
            patched: false,
        },
    };
    desk.controller.give(order, desk.now());
    desk.run(ANSWER_TIMEOUT, |controller| controller.outcome().is_some());
    match desk.controller.outcome() {
        Some(Outcome::Ok) => {}
        Some(outcome) => {
            let why = explain_outcome(outcome);
            return Err(format!("{} was not changed: {why}", sink.name).into());
        }
        None => {
            return Err(format!(
                "{} did not answer. It may have changed or not. To find out, run \"osa list\"",
                sink.name
            )
            .into());
        }
    }
    let Some(source) = source else {
        println!("{} is disconnected.", sink.name);
        return Ok(());
    };
    println!("Connected. {} will remember this.", sink.name);

    // That it was saved does not mean that there is anything to hear.
    println!("Waiting for the audio...");
    let find = |controller: &osa_control::Controller| {
        let map = Map::new(&controller.found().collect::<Vec<_>>());
        let id = (sink.device_id, sink.port);
        let sink = map.sinks.iter().find(|s| (s.device_id, s.port) == id)?;
        Some((sink.record.status, map.describe(sink)))
    };
    let playing =
        |found: &Option<(SinkStatus, String)>| matches!(found, Some((SinkStatus::Playing, _)));
    // The old connection plays until the new one does, so look a bit longer.
    desk.run(Duration::from_millis(1500), |_| false);
    desk.run(WATCH, |controller| playing(&find(controller)));
    let found = find(&desk.controller);
    if playing(&found) {
        println!("It works: {} is playing {}.", sink.name, source.name);
        return Ok(());
    }
    let now = found.map_or_else(|| "it is gone".to_owned(), |(_, text)| text);
    println!("No audio yet. {}: {now}.", sink.name);
    if !source.running {
        println!(
            "It starts by itself once the device of {} runs.",
            source.name
        );
    } else {
        println!("It keeps trying. If nothing changes, run \"osa check\" on both computers.");
    }
    Ok(())
}

/// Changes what a program on this computer will play when it is started.
fn change_closed(sink: &Sink, source: Option<&Source>) -> Result<()> {
    if sink.record.locked {
        let why = explain_outcome(Outcome::Locked);
        return Err(format!("{} was not changed: {why}", sink.name).into());
    }
    // While we have the port, the program cannot start and write the same file.
    let _closed = Port::open(([0, 0, 0, 0], sink.port).into())
        .map_err(|_| format!("{} is being opened right now. Please try again", sink.name))?;
    let connection = Connection {
        revision: sink.record.revision.wrapping_add(1),
        wanted: source.map(|source| Wanted {
            stream: source.stream,
            name: source.computer.clone(),
            address: None,
        }),
    };
    save_connection(sink.record.sink_id, &connection)?;
    match source {
        Some(source) => println!(
            "Saved. {} will play {} when it is opened.",
            sink.name, source.name
        ),
        None => println!("{} is disconnected.", sink.name),
    }
    Ok(())
}
