//! Computers with both a cable and Wi-Fi, in simulated time.

use std::net::{Ipv4Addr, SocketAddrV4};

use osa_control::*;
use osa_protocol::{Outcome, SinkStatus, StreamRef};

const STEP: f64 = 0.02;
/// How long packets take at most by Wi-Fi and by cable, in milliseconds.
const WIFI_DELAY: u64 = 150;
const CABLE_DELAY: u64 = 3;

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z >> 31
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A network connection, and the network that it is plugged into.
#[derive(Clone)]
struct Plug {
    adapter: Adapter,
    network: u8,
    up: bool,
}

const WIFI: u8 = 1;
const DIRECT_CABLE: u8 = 2;

fn plug(ip: [u8; 4], prefix: u8, wireless: bool, network: u8) -> Plug {
    let adapter = Adapter {
        address: ip.into(),
        prefix,
        wireless,
        speed: if wireless { 144_000_000 } else { 1_000_000_000 },
    };
    Plug {
        adapter,
        network,
        up: true,
    }
}

/// On the home router's network, by Wi-Fi.
fn wifi(n: u8) -> Plug {
    plug([192, 168, 1, n], 24, true, WIFI)
}

/// On the same network, by cable.
fn router_cable(n: u8) -> Plug {
    plug([192, 168, 1, n], 24, false, WIFI)
}

/// Straight from one computer to the other.
fn direct_cable(n: u8) -> Plug {
    plug([169, 254, 3, n], 16, false, DIRECT_CABLE)
}

struct Program {
    device_id: u64,
    port: u16,
    plugs: Vec<Plug>,
    node: Option<Node>,
    saved: Connection,
    gate: Gate,
    targets: Vec<Target>,
    session: u32,
    last_audio: f64,
    /// The address that the last audio came from.
    heard_from: Option<Ipv4Addr>,
    next_look: f64,
}

impl Program {
    fn adapters(&self) -> Vec<Adapter> {
        let up = self.plugs.iter().filter(|plug| plug.up);
        up.map(|plug| plug.adapter).collect()
    }

    /// Windows sends by cable if it can, and from that connection's address.
    fn way_to(&self, address: Ipv4Addr) -> Option<&Plug> {
        let plugs = self.plugs.iter();
        let fitting = plugs.filter(|plug| plug.up && plug.adapter.reaches(address));
        fitting.min_by_key(|plug| plug.adapter.wireless)
    }
}

#[derive(Clone)]
enum Parcel {
    Control(Vec<u8>),
    Media(StreamRef, u32),
}

struct World {
    now: f64,
    dice: Dice,
    programs: Vec<Program>,
    on_the_way: Vec<(f64, usize, SocketAddrV4, Parcel)>,
    /// Nothing but broadcasts gets through the direct cable.
    cable_is_blocked: bool,
}

/// The source is always the first program.
const SOURCE: usize = 0;

impl World {
    /// One source and the given receivers, which want to hear it.
    fn new(seed: u64, plugs: &[&[Plug]]) -> Self {
        let wanted = Wanted {
            stream: StreamRef {
                device_id: 1,
                stream_id: 0,
            },
            name: "stage".into(),
            address: None,
        };
        let program = |(n, plugs): (usize, &&[Plug])| Program {
            device_id: n as u64 + 1,
            port: if n == SOURCE { 47_802 } else { 47_800 },
            plugs: plugs.to_vec(),
            node: None,
            saved: Connection {
                revision: 1,
                wanted: (n != SOURCE).then(|| wanted.clone()),
                patch: Vec::new(),
            },
            gate: Gate::Closed,
            targets: Vec::new(),
            session: 0,
            last_audio: f64::NEG_INFINITY,
            heard_from: None,
            next_look: 0.0,
        };
        Self {
            now: 0.0,
            dice: Dice(seed),
            programs: plugs.iter().enumerate().map(program).collect(),
            on_the_way: Vec::new(),
            cable_is_blocked: false,
        }
    }

    /// Starts a program. Like osa-send, the source does not know its channels yet.
    fn start(&mut self, index: usize) {
        let mut dice = Dice(self.dice.next());
        let run_id = self.dice.next() as u32;
        let program = &mut self.programs[index];
        let config = NodeConfig {
            device_id: program.device_id,
            run_id,
            port: program.port,
            sink: (index != SOURCE).then_some(SinkConfig {
                sink_id: 0,
                channels: 48,
                manual: false,
                least_delay_ms: 5,
            }),
            source: (index == SOURCE).then(|| SourceConfig {
                stream_id: 0,
                name: "console".into(),
                channels: 0,
                sample_rate: 48_000,
            }),
            without_key: Gate::Anyone,
        };
        let mut node = Node::new(config, Box::new(move || dice.next()), self.now);
        let mut out = Vec::new();
        node.set_computer(format!("computer {index}"), false);
        node.set_connection(Some(program.saved.clone()));
        node.set_adapters(program.adapters());
        let code = SystemCode::from_bytes([7; 10]);
        node.set_key(KeyState::Ready(code.key()), &mut out);
        program.gate = Gate::Closed;
        program.targets.clear();
        program.next_look = self.now + 1.0;
        program.node = Some(node);
        self.act(index, out);
    }

    fn start_all(&mut self) {
        self.start(SOURCE);
        self.open_device();
        for index in 1..self.programs.len() {
            self.start(index);
        }
    }

    fn stop(&mut self, index: usize) {
        if let Some(mut node) = self.programs[index].node.take() {
            let mut out = Vec::new();
            node.stop(self.now, &mut out);
            self.act(index, out);
        }
        self.programs[index].targets.clear();
        self.programs[index].session = 0;
    }

    fn open_device(&mut self) {
        let session = self.dice.next() as u32 | 1;
        let mut out = Vec::new();
        self.programs[SOURCE].session = session;
        let node = self.programs[SOURCE].node.as_mut().unwrap();
        node.set_session(session, 48, &mut out);
        self.act(SOURCE, out);
    }

    fn send(&mut self, from: usize, to: SocketAddrV4, parcel: Parcel) {
        let Some(way) = self.programs[from].way_to(*to.ip()) else {
            return;
        };
        let sender = SocketAddrV4::new(way.adapter.address, self.programs[from].port);
        let network = way.network;
        if self.cable_is_blocked && network == DIRECT_CABLE {
            return;
        }
        let wireless = way.adapter.wireless;
        let delay = if wireless { WIFI_DELAY } else { CABLE_DELAY };
        let has =
            |plug: &Plug| plug.up && plug.network == network && plug.adapter.address == *to.ip();
        let fits = |p: &Program| p.port == to.port() && p.plugs.iter().any(has);
        if let Some(receiver) = self.programs.iter().position(fits) {
            let arrival = self.now + self.dice.below(delay) as f64 / 1000.0;
            self.on_the_way.push((arrival, receiver, sender, parcel));
        }
    }

    fn broadcast(&mut self, from: usize, to: Ipv4Addr, packet: &[u8]) {
        let Some(way) = self.programs[from].way_to(to) else {
            return;
        };
        let sender = SocketAddrV4::new(way.adapter.address, self.programs[from].port);
        let network = way.network;
        let has = |plug: &Plug| {
            plug.up && plug.network == network && plug.adapter.broadcast() == Some(to)
        };
        for receiver in 0..self.programs.len() {
            if receiver != from && self.programs[receiver].plugs.iter().any(has) {
                let parcel = Parcel::Control(packet.to_vec());
                self.on_the_way.push((self.now, receiver, sender, parcel));
            }
        }
    }

    fn act(&mut self, index: usize, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Send { to, packet } => self.send(index, to, Parcel::Control(packet)),
                Action::Broadcast { to, packet } => self.broadcast(index, to, &packet),
                Action::Gate(gate) => self.programs[index].gate = gate,
                Action::Targets(targets) => self.programs[index].targets = targets,
                Action::Save { id, what } => {
                    if let Save::Connection(connection) | Save::Address(connection) = what {
                        self.programs[index].saved = connection;
                    }
                    let mut out = Vec::new();
                    let node = self.programs[index].node.as_mut().unwrap();
                    node.saved(id, Outcome::Ok, self.now, &mut out);
                    self.act(index, out);
                }
            }
        }
    }

    fn arrive(&mut self, to: usize, from: SocketAddrV4, parcel: Parcel) {
        let program = &mut self.programs[to];
        let Some(node) = &mut program.node else {
            return;
        };
        let mut out = Vec::new();
        match parcel {
            Parcel::Control(packet) => node.receive(&packet, from, self.now, &mut out),
            Parcel::Media(arrived, session) => {
                if let Gate::Only {
                    address,
                    stream,
                    session_id,
                } = program.gate
                    && (address, stream) == (from, arrived)
                {
                    if session_id == session {
                        program.last_audio = self.now;
                        program.heard_from = Some(*from.ip());
                    } else {
                        node.unknown_session(self.now);
                    }
                }
            }
        }
        self.act(to, out);
    }

    fn step(&mut self) {
        self.now += STEP;
        let now = self.now;
        let (due, later) = std::mem::take(&mut self.on_the_way)
            .into_iter()
            .partition(|parcel| parcel.0 <= now);
        self.on_the_way = later;
        for (_, to, from, parcel) in due {
            self.arrive(to, from, parcel);
        }
        for index in 0..self.programs.len() {
            let program = &mut self.programs[index];
            let adapters = program.adapters();
            let arrives = now - program.last_audio < 1.0;
            let Some(node) = &mut program.node else {
                continue;
            };
            if now >= program.next_look {
                program.next_look = now + 1.0;
                node.set_adapters(adapters);
            }
            let mut out = Vec::new();
            node.poll(now, arrives, &mut out);
            self.act(index, out);
        }
        let source = &self.programs[SOURCE];
        if source.node.is_some() && source.session != 0 {
            let stream = StreamRef {
                device_id: source.device_id,
                stream_id: 0,
            };
            let parcel = Parcel::Media(stream, source.session);
            for target in source.targets.clone() {
                if target.until > now {
                    self.send(SOURCE, target.address, parcel.clone());
                }
            }
        }
    }

    fn run(&mut self, seconds: f64) {
        let end = self.now + seconds;
        while self.now < end {
            self.step();
        }
    }

    /// Runs, and returns the longest time that a receiver was without audio.
    fn longest_silence(&mut self, index: usize, seconds: f64) -> f64 {
        let end = self.now + seconds;
        let mut longest = 0.0_f64;
        while self.now < end {
            self.step();
            longest = longest.max(self.now - self.programs[index].last_audio);
        }
        longest
    }

    fn on_the_cable(&self, index: usize) -> bool {
        let heard_from = self.programs[index].heard_from;
        heard_from == Some(Ipv4Addr::new(169, 254, 3, 10))
    }

    fn view(&self, index: usize) -> SinkView {
        let node = self.programs[index].node.as_ref().unwrap();
        node.status(self.now).sink
    }
}

#[test]
fn a_cable_is_used_even_if_wifi_worked_before() {
    let mut world = World::new(1, &[&[wifi(10)], &[wifi(20)]]);
    world.start_all();
    world.run(10.0);
    assert!(!world.on_the_cable(1));
    // The next day there is a cable too.
    world.stop(0);
    world.stop(1);
    world.run(30.0);
    world.programs[0].plugs.push(direct_cable(10));
    world.programs[1].plugs.push(direct_cable(20));
    world.start_all();
    world.run(15.0);
    assert!(world.on_the_cable(1));
    // And from then on it is the first thing to try.
    let address = world.programs[1].saved.wanted.clone().unwrap().address;
    assert_eq!(address.unwrap().to_string(), "169.254.3.10:47802");
}

#[test]
fn a_cable_plugged_in_later_takes_over_without_a_gap() {
    let mut worst = 0.0_f64;
    for seed in 0..200 {
        let mut world = World::new(seed, &[&[wifi(10)], &[wifi(20)]]);
        world.start_all();
        let pause = world.dice.below(40) as f64 / 10.0;
        world.run(10.0 + pause);
        world.programs[0].plugs.push(direct_cable(10));
        world.programs[1].plugs.push(direct_cable(20));
        worst = worst.max(world.longest_silence(1, 20.0));
        assert!(world.on_the_cable(1), "seed {seed}");
        // It stays there, and does not keep making new connections.
        worst = worst.max(world.longest_silence(1, 100.0));
        assert!(world.on_the_cable(1), "seed {seed}");
        // Without the cable, it goes back to Wi-Fi.
        world.programs[0].plugs[1].up = false;
        world.programs[1].plugs[1].up = false;
        let without = world.longest_silence(1, 20.0);
        assert!(without < 2.0, "seed {seed}: {without}");
        assert!(!world.on_the_cable(1));
    }
    println!("longest gap: {worst:.2} s");
    assert!(worst < 0.5, "{worst}");
}

#[test]
fn a_cable_behind_a_firewall_does_no_harm_and_is_used_once_it_works() {
    let mut worst = 0.0_f64;
    for seed in 0..500 {
        let mut world = World::new(seed, &[&[wifi(10)], &[wifi(20)]]);
        world.start_all();
        world.run(10.0);
        // Announcements arrive by this cable, but a firewall stops what is sent back.
        world.programs[0].plugs.push(direct_cable(10));
        world.programs[1].plugs.push(direct_cable(20));
        world.cable_is_blocked = true;
        worst = worst.max(world.longest_silence(1, 50.0));
        assert!(!world.on_the_cable(1));
        assert_eq!(world.view(1).status, SinkStatus::Playing);
        world.cable_is_blocked = false;
        worst = worst.max(world.longest_silence(1, 40.0));
        assert!(world.on_the_cable(1), "seed {seed}");
    }
    println!("longest gap: {worst:.2} s");
    assert!(worst < 0.5, "{worst}");
}

#[test]
fn a_cable_from_the_router_hardly_interrupts() {
    for who in [0, 1] {
        for seed in 0..50 {
            let mut world = World::new(seed, &[&[wifi(10)], &[wifi(20)]]);
            world.start_all();
            let pause = world.dice.below(40) as f64 / 10.0;
            world.run(10.0 + pause);
            world.programs[who].plugs.push(router_cable(50));
            let silence = world.longest_silence(1, 30.0);
            assert!(silence < 1.5, "{who}, seed {seed}: {silence}");
        }
    }
}

/// One that plays is worth more than two that break up.
#[test]
fn the_network_limit_counts_for_those_who_move() {
    let speed = |mut plug: Plug, mbit: u64| {
        plug.adapter.speed = mbit * 1_000_000;
        plug
    };
    for seed in 0..50 {
        // A slow cable next to fast Wi-Fi.
        let wifi = [10, 20, 21].map(|n| [speed(wifi(n), 1200)]);
        let mut world = World::new(seed, &[&wifi[0], &wifi[1], &wifi[2]]);
        world.start_all();
        world.run(20.0);
        for (index, n) in [10, 20, 21].into_iter().enumerate() {
            let cable = speed(direct_cable(n), 100);
            world.programs[index].plugs.push(cable);
        }
        let silence = world.longest_silence(1, 60.0);
        assert!(silence < 1.0, "seed {seed}: {silence}");
        let on_the_cable = [1, 2].map(|index| world.on_the_cable(index));
        assert_eq!(on_the_cable.iter().filter(|on| **on).count(), 1);
        let playing = [1, 2].map(|index| world.view(index).status);
        assert_eq!(playing, [SinkStatus::Playing; 2], "seed {seed}");
    }
    for seed in 0..50 {
        // A fast cable fails, and the Wi-Fi only carries one.
        let plugs = [10, 20, 21].map(|n| [wifi(n), direct_cable(n)]);
        let mut world = World::new(seed, &[&plugs[0], &plugs[1], &plugs[2]]);
        world.start_all();
        world.run(20.0);
        assert_eq!(world.programs[SOURCE].targets.len(), 2);
        for program in &mut world.programs {
            program.plugs[1].up = false;
        }
        world.run(40.0);
        assert_eq!(world.programs[SOURCE].targets.len(), 1, "seed {seed}");
        let refused = (1..3).filter(|&n| world.view(n).reason == Some(Outcome::TooSlow));
        assert_eq!(refused.count(), 1, "seed {seed}");
        for program in &mut world.programs {
            program.plugs[1].up = true;
        }
        world.run(60.0);
        let playing = [1, 2].map(|index| world.view(index).status);
        assert_eq!(playing, [SinkStatus::Playing; 2], "seed {seed}");
    }
}

#[test]
fn the_network_limit_counts_before_the_device_is_open() {
    for device_first in [true, false] {
        let wifi = [wifi(10), wifi(20), wifi(21), wifi(22)];
        let plugs: Vec<_> = wifi.iter().map(std::slice::from_ref).collect();
        let mut world = World::new(3, &plugs);
        world.start(SOURCE);
        if device_first {
            world.open_device();
        }
        for index in 1..4 {
            world.start(index);
        }
        world.run(5.0);
        if !device_first {
            world.open_device();
        }
        world.run(60.0);
        assert_eq!(world.programs[SOURCE].targets.len(), 1, "{device_first}");
        let refused = (1..4).filter(|&n| world.view(n).reason == Some(Outcome::TooSlow));
        assert_eq!(refused.count(), 2, "{device_first}");
    }
}
