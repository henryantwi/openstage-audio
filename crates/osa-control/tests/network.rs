//! Whole systems on a simulated network, in simulated time.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::net::{Ipv4Addr, SocketAddrV4};

use osa_control::*;
use osa_protocol::{
    Announcement, Connect, Envelope, Health, Message, Outcome, Record, SILENT, Setting, SinkStatus,
    StreamRef,
};

/// Time between polls.
const STEP: f64 = 0.05;
/// Media is simulated as one packet to each target this often.
const MEDIA_EVERY: usize = 2;
const BROADCAST: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 255);

fn code(n: u8) -> SystemCode {
    SystemCode::from_bytes([n; 10])
}

/// SplitMix64, so that every run is the same.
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

    fn chance(&mut self, p: f64) -> bool {
        ((self.next() >> 11) as f64 / (1_u64 << 53) as f64) < p
    }

    fn random(&mut self) -> Random {
        let mut dice = Dice(self.next());
        Box::new(move || dice.next())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    /// Sends stream 0, like osa-send.
    Stage,
    /// Has destination 0 and sends stream 1, like the driver.
    Daw,
    /// Has destination 1, like osa-listen.
    Listener,
}

struct Program {
    role: Role,
    device_id: u64,
    port: u16,
    ip: Ipv4Addr,
    node: Option<Node>,
    key: KeyState,
    /// What is on disk.
    saved: Connection,
    /// The same for everything else, in order.
    settings: Vec<Save>,
    gate: Gate,
    targets: Vec<Target>,
    session: u32,
    last_audio: f64,
    connected: bool,
    wireless: bool,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Parcel {
    Control(Vec<u8>),
    Media { stream: StreamRef, session: u32 },
}

type Waiting = Reverse<(u64, u64, usize, SocketAddrV4, Parcel)>;

struct World {
    now: f64,
    steps: usize,
    dice: Dice,
    programs: Vec<Program>,
    on_the_way: BinaryHeap<Waiting>,
    count: u64,
    loss: f64,
    /// Everything that was ever sent: to, from and the packet.
    record: Vec<(SocketAddrV4, SocketAddrV4, Vec<u8>)>,
    controller: Option<Controller>,
    /// Saving takes longer than anyone waits.
    save_slowly: bool,
    /// How much audio went to each address.
    media_to: HashMap<SocketAddrV4, u64>,
}

const CONTROLLER: usize = usize::MAX;
const CONTROLLER_ADDRESS: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 99), 5_000);
const CONTROLLER_ID: u64 = 99;

fn adapter(ip: Ipv4Addr, wireless: bool) -> Vec<Adapter> {
    vec![Adapter {
        address: ip,
        prefix: 24,
        wireless,
        speed: 1_000_000_000,
    }]
}

impl World {
    fn new(seed: u64, roles: &[Role]) -> Self {
        let mut world = Self {
            now: 0.0,
            steps: 0,
            dice: Dice(seed),
            programs: Vec::new(),
            on_the_way: BinaryHeap::new(),
            count: 0,
            loss: 0.0,
            record: Vec::new(),
            controller: None,
            save_slowly: false,
            media_to: HashMap::new(),
        };
        for (n, &role) in roles.iter().enumerate() {
            world.programs.push(Program {
                role,
                device_id: n as u64 + 1,
                port: match role {
                    Role::Stage => 47_802,
                    Role::Daw => 47_800,
                    Role::Listener => 47_801,
                },
                ip: Ipv4Addr::new(10, 0, 0, n as u8 + 1),
                node: None,
                key: KeyState::Ready(code(7).key()),
                saved: Connection::default(),
                settings: Vec::new(),
                gate: Gate::Closed,
                targets: Vec::new(),
                session: 0,
                last_audio: f64::NEG_INFINITY,
                connected: true,
                wireless: false,
            });
        }
        world
    }

    fn want(&mut self, program: usize, source: usize) {
        let stream = self.stream(source);
        self.programs[program].saved.wanted = Some(Wanted {
            stream,
            name: format!("computer {source}"),
            address: None,
        });
    }

    fn stream(&self, program: usize) -> StreamRef {
        let program = &self.programs[program];
        StreamRef {
            device_id: program.device_id,
            stream_id: u16::from(program.role == Role::Daw),
        }
    }

    fn start(&mut self, index: usize) {
        let (random, run_id) = (self.dice.random(), self.dice.next() as u32);
        let session = self.dice.next() as u32 | 1;
        let program = &mut self.programs[index];
        let sink_id = match program.role {
            Role::Stage => None,
            Role::Daw => Some(0),
            Role::Listener => Some(1),
        };
        let stream_id = match program.role {
            Role::Stage => Some(0),
            Role::Daw => Some(1),
            Role::Listener => None,
        };
        let config = NodeConfig {
            device_id: program.device_id,
            run_id,
            port: program.port,
            sink: sink_id.map(|sink_id| SinkConfig {
                sink_id,
                channels: 2,
                manual: false,
                least_delay_ms: 5,
            }),
            source: stream_id.map(|stream_id| SourceConfig {
                stream_id,
                name: "x".into(),
                channels: 48,
                sample_rate: 48_000,
            }),
            without_key: Gate::Anyone,
        };
        let mut node = Node::new(config, random, self.now);
        program.gate = Gate::Closed;
        program.targets.clear();
        program.session = if stream_id.is_some() { session } else { 0 };
        let mut out = Vec::new();
        node.set_computer(format!("computer {index}"), false);
        node.set_adapters(adapter(program.ip, program.wireless));
        node.set_connection(Some(program.saved.clone()));
        node.set_key(program.key.clone(), &mut out);
        node.set_session(program.session, 48, &mut out);
        program.node = Some(node);
        self.act(index, out);
    }

    fn start_all(&mut self) {
        for index in 0..self.programs.len() {
            self.start(index);
        }
    }

    /// Ends a program, with or without a goodbye.
    fn stop(&mut self, index: usize, crash: bool) {
        let Some(mut node) = self.programs[index].node.take() else {
            return;
        };
        if !crash {
            let mut out = Vec::new();
            node.stop(self.now, &mut out);
            self.act(index, out);
        }
        self.programs[index].targets.clear();
        self.programs[index].gate = Gate::Closed;
    }

    fn set_session(&mut self, index: usize, session: u32) {
        let mut out = Vec::new();
        self.programs[index].session = session;
        if let Some(node) = &mut self.programs[index].node {
            node.set_session(session, 48, &mut out);
        }
        self.act(index, out);
    }

    fn move_to(&mut self, index: usize, ip: Ipv4Addr) {
        let program = &mut self.programs[index];
        program.ip = ip;
        let wireless = program.wireless;
        if let Some(node) = &mut program.node {
            node.set_adapters(adapter(ip, wireless));
        }
    }

    fn add_controller(&mut self, key: u8) {
        self.add_controller_as(CONTROLLER_ID, key);
    }

    fn add_controller_as(&mut self, device_id: u64, key: u8) {
        let key = Some(code(key).key());
        let random = self.dice.random();
        let port = CONTROLLER_ADDRESS.port();
        let mut controller = Controller::new(device_id, port, key, random, self.now);
        controller.set_adapters(adapter(*CONTROLLER_ADDRESS.ip(), false));
        self.controller = Some(controller);
    }

    fn post(&mut self, to: usize, from: SocketAddrV4, parcel: Parcel) {
        if self.dice.chance(self.loss) {
            return;
        }
        let copies = if self.dice.chance(self.loss / 4.0) {
            2
        } else {
            1
        };
        for _ in 0..copies {
            let delay = 0.001 + self.dice.below(40) as f64 * 0.001;
            self.count += 1;
            let arrival = ((self.now + delay) * 1e6) as u64;
            let waiting = (arrival, self.count, to, from, parcel.clone());
            self.on_the_way.push(Reverse(waiting));
        }
    }

    fn is_connected(&self, index: usize) -> bool {
        index == CONTROLLER || self.programs[index].connected
    }

    fn act(&mut self, from: usize, actions: Vec<Action>) {
        let address = match from {
            CONTROLLER => CONTROLLER_ADDRESS,
            _ => SocketAddrV4::new(self.programs[from].ip, self.programs[from].port),
        };
        for action in actions {
            match action {
                Action::Send { to, packet } => self.send(from, address, to, packet),
                Action::Broadcast { to, packet } => {
                    assert_eq!(to, BROADCAST);
                    let to = SocketAddrV4::new(BROADCAST, 0);
                    self.record.push((to, address, packet.clone()));
                    if self.is_connected(from) {
                        self.broadcast(address, &packet);
                    }
                }
                Action::Gate(gate) => self.programs[from].gate = gate,
                Action::Targets(targets) => self.programs[from].targets = targets,
                Action::Save { .. } if self.save_slowly => {}
                Action::Save { id, what } => {
                    let mut out = Vec::new();
                    let program = &mut self.programs[from];
                    let node = program.node.as_mut().unwrap();
                    match &what {
                        Save::Connection(connection) | Save::Address(connection) => {
                            program.saved = connection.clone();
                        }
                        Save::Labels(labels) => node.set_labels(labels.clone()),
                        Save::Name(_) | Save::Locked(_) | Save::Delay(_) => {}
                    }
                    if !matches!(what, Save::Connection(_) | Save::Address(_)) {
                        program.settings.push(what);
                    }
                    node.saved(id, Outcome::Ok, self.now, &mut out);
                    self.act(from, out);
                }
            }
        }
    }

    fn broadcast(&mut self, from: SocketAddrV4, packet: &[u8]) {
        for index in (0..self.programs.len()).chain([CONTROLLER]) {
            if self.is_connected(index) {
                self.post(index, from, Parcel::Control(packet.to_vec()));
            }
        }
    }

    fn who_has(&self, address: SocketAddrV4) -> Option<usize> {
        if address == CONTROLLER_ADDRESS {
            return Some(CONTROLLER);
        }
        let has = |p: &Program| (p.ip, p.port) == (*address.ip(), address.port());
        self.programs.iter().position(has)
    }

    fn send(&mut self, from: usize, address: SocketAddrV4, to: SocketAddrV4, packet: Vec<u8>) {
        self.record.push((to, address, packet.clone()));
        if let Some(target) = self.who_has(to)
            && self.is_connected(from)
            && self.is_connected(target)
        {
            self.post(target, address, Parcel::Control(packet));
        }
    }

    fn deliver(&mut self) {
        let now = (self.now * 1e6) as u64;
        while self.on_the_way.peek().is_some_and(|p| p.0.0 <= now) {
            let Some(Reverse((_, _, to, from, parcel))) = self.on_the_way.pop() else {
                return;
            };
            self.arrive(to, from, parcel);
        }
    }

    fn arrive(&mut self, to: usize, from: SocketAddrV4, parcel: Parcel) {
        let now = self.now;
        if to == CONTROLLER {
            if let (Some(controller), Parcel::Control(packet)) = (&mut self.controller, parcel) {
                controller.receive(&packet, from, now);
            }
            return;
        }
        let program = &mut self.programs[to];
        let Some(node) = &mut program.node else {
            return;
        };
        let mut out = Vec::new();
        match parcel {
            Parcel::Control(packet) => node.receive(&packet, from, now, &mut out),
            Parcel::Media { stream, session } => match program.gate {
                Gate::Anyone => program.last_audio = now,
                Gate::Only {
                    address,
                    stream: wanted,
                    session_id,
                } if address == from && stream == wanted => {
                    if session_id == session {
                        program.last_audio = now;
                    } else {
                        node.unknown_session(now);
                    }
                }
                _ => {}
            },
        }
        self.act(to, out);
    }

    fn step(&mut self) {
        self.now += STEP;
        self.steps += 1;
        self.deliver();
        for index in 0..self.programs.len() {
            let program = &mut self.programs[index];
            let arrives = self.now - program.last_audio < 1.0;
            let mut out = Vec::new();
            if let Some(node) = &mut program.node {
                node.poll(self.now, arrives, &mut out);
            }
            self.act(index, out);
            if self.steps.is_multiple_of(MEDIA_EVERY) {
                self.send_audio(index);
            }
        }
        let mut out = Vec::new();
        if let Some(controller) = &mut self.controller {
            controller.poll(self.now, &mut out);
        }
        self.act(CONTROLLER, out);
    }

    fn send_audio(&mut self, index: usize) {
        let program = &self.programs[index];
        if program.session == 0 || program.node.is_none() {
            return;
        }
        let from = SocketAddrV4::new(program.ip, program.port);
        let (stream, session) = (self.stream(index), program.session);
        let targets = program.targets.clone();
        let now = self.now;
        for target in targets.iter().filter(|target| target.until > now) {
            *self.media_to.entry(target.address).or_default() += 1;
            if let Some(to) = self.who_has(target.address)
                && self.is_connected(index)
                && self.is_connected(to)
            {
                self.post(to, from, Parcel::Media { stream, session });
            }
        }
    }

    fn run(&mut self, seconds: f64) {
        let end = self.now + seconds;
        while self.now < end {
            self.step();
        }
    }

    fn plays(&self, index: usize) -> bool {
        self.now - self.programs[index].last_audio < 0.5
    }

    /// Runs until a program plays, and returns how long that took.
    fn time_to_play(&mut self, index: usize) -> f64 {
        let started = self.now;
        while !self.plays(index) {
            self.step();
            assert!(self.now - started < 60.0, "{index} never plays");
        }
        self.now - started
    }

    fn status(&self, index: usize) -> NodeStatus {
        self.programs[index].node.as_ref().unwrap().status(self.now)
    }

    fn give(&mut self, sink: usize, source: Option<usize>, revision: u32) {
        let order = Order {
            device_id: self.programs[sink].device_id,
            port: self.programs[sink].port,
            message: Message::Connect(Connect {
                sink_id: u16::from(self.programs[sink].role == Role::Listener),
                expected_revision: revision,
                source: source.map(|source| self.stream(source)),
                name: "someone".into(),
                patch: Vec::new(),
            }),
        };
        self.controller.as_mut().unwrap().give(order, self.now);
    }

    fn set(&mut self, index: usize, setting: Setting) -> Outcome {
        let order = Order {
            device_id: self.programs[index].device_id,
            port: self.programs[index].port,
            message: Message::Set(setting),
        };
        self.controller.as_mut().unwrap().give(order, self.now);
        self.outcome()
    }

    fn outcome(&mut self) -> Outcome {
        let started = self.now;
        loop {
            self.step();
            if let Some(outcome) = self.controller.as_ref().unwrap().outcome() {
                return outcome;
            }
            assert!(self.now - started < 30.0, "no answer");
        }
    }
}

use Role::*;

#[test]
fn saved_connections_start_by_themselves_in_any_order() {
    for order in [
        [0, 1, 2],
        [2, 1, 0],
        [1, 2, 0],
        [1, 0, 2],
        [0, 2, 1],
        [2, 0, 1],
    ] {
        let mut world = World::new(1, &[Stage, Daw, Listener]);
        world.want(1, 0);
        world.want(2, 1);
        for index in order {
            world.start(index);
            world.run(20.0);
        }
        assert!(world.plays(1) && world.plays(2), "{order:?}");
        assert_eq!(world.status(1).sink.status, SinkStatus::Playing);
        assert_eq!(
            world.status(0).listeners[0].1.as_deref(),
            Some("computer 1")
        );
    }
}

#[test]
fn a_quick_network_connects_within_a_second() {
    let mut world = World::new(2, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    assert!(world.time_to_play(1) < 1.0);
    // Either side restarts, with and without a goodbye.
    for (who, crash) in [(0, false), (0, true), (1, false), (1, true)] {
        world.stop(who, crash);
        world.run(20.0);
        assert!(!world.plays(1));
        world.start(who);
        let time = world.time_to_play(1);
        assert!(time < 1.5, "{who} {crash}: {time}");
        world.run(5.0);
    }
}

#[test]
fn a_restart_too_quick_to_notice_is_noticed() {
    let mut world = World::new(3, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(10.0);
    world.stop(0, true);
    world.start(0);
    world.run(0.5);
    let time = world.time_to_play(1);
    assert!(time < 1.5, "{time}");
}

#[test]
fn short_cable_pulls_need_no_new_connection() {
    let mut world = World::new(4, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(10.0);
    for seconds in [3.0, 9.0, 30.0, 300.0] {
        world.programs[1].connected = false;
        world.run(seconds);
        assert!(!world.plays(1));
        world.programs[1].connected = true;
        let time = world.time_to_play(1);
        let limit = if seconds < 10.0 { 0.3 } else { 2.5 };
        assert!(time < limit, "{seconds}: {time}");
        world.run(5.0);
    }
}

#[test]
fn sending_stops_soon_after_a_receiver_is_gone() {
    let mut world = World::new(5, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(10.0);
    world.stop(1, true);
    world.run(16.0);
    let sent = world.media_to.clone();
    world.run(60.0);
    assert_eq!(world.media_to, sent);
    // And at once if it says goodbye.
    world.start(1);
    world.run(5.0);
    world.stop(1, false);
    world.run(0.2);
    let sent = world.media_to.clone();
    world.run(10.0);
    assert_eq!(world.media_to, sent);
}

#[test]
fn a_new_address_takes_over_the_old_place() {
    for who in [0, 1] {
        let mut world = World::new(6, &[Stage, Daw]);
        world.want(1, 0);
        world.start_all();
        world.run(10.0);
        let old = SocketAddrV4::new(world.programs[1].ip, 47_800);
        world.move_to(who, Ipv4Addr::new(10, 0, 0, 77));
        world.run(0.5);
        let time = world.time_to_play(1);
        assert!(time < 7.0, "{who}: {time}");
        if who == 1 {
            // The old address gets nothing any more.
            let sent = world.media_to[&old];
            world.run(5.0);
            assert_eq!(world.media_to[&old], sent);
        }
        assert_eq!(world.status(0).listeners.len(), 1);
    }
}

#[test]
fn a_vanished_device_comes_back() {
    let mut world = World::new(7, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(10.0);
    world.set_session(0, 0);
    world.run(100.0);
    assert_eq!(world.status(1).sink.status, SinkStatus::NoDevice);
    world.set_session(0, 1234);
    assert!(world.time_to_play(1) < 0.5);
    // Even if nothing says so, the audio itself does.
    world.run(5.0);
    world.loss = 1.0;
    world.set_session(0, 0);
    world.set_session(0, 5678);
    world.loss = 0.0;
    world.run(0.1);
    world.programs[1].last_audio = f64::NEG_INFINITY;
    assert!(world.time_to_play(1) < 0.5);
}

#[test]
fn trouble_of_every_kind_always_ends_with_everything_playing() {
    let mut worst = 0.0_f64;
    for seed in 0..500 {
        let mut world = World::new(seed, &[Stage, Daw, Listener, Listener]);
        world.want(1, 0);
        world.want(2, 1);
        world.want(3, 1);
        world.start_all();
        world.loss = 0.3;
        let mut address = 100;
        for _ in 0..30 {
            let who = world.dice.below(4) as usize;
            match world.dice.below(6) {
                0 => world.stop(who, true),
                1 => world.stop(who, false),
                2 if world.programs[who].node.is_none() => world.start(who),
                3 => world.programs[who].connected ^= true,
                4 => {
                    address += 1;
                    world.move_to(who, Ipv4Addr::new(10, 0, 0, address));
                }
                5 if who < 2 => {
                    let lost = world.dice.below(2) == 0;
                    let session = world.dice.next() as u32 | 1;
                    world.set_session(who, if lost { 0 } else { session });
                }
                _ => {}
            }
            let pause = world.dice.below(40) as f64 / 10.0;
            world.run(pause);
        }
        for who in 0..4 {
            world.programs[who].connected = true;
            if world.programs[who].node.is_none() {
                world.start(who);
            }
            if who < 2 && world.programs[who].session == 0 {
                world.set_session(who, 99);
            }
        }
        // The network stays as bad as it was.
        let healed = world.now;
        while !(1..4).all(|who| world.plays(who)) {
            world.step();
            assert!(world.now - healed < 20.0, "seed {seed}");
        }
        worst = worst.max(world.now - healed);
    }
    println!("longest recovery: {worst:.1} s");
    assert!(worst < 15.0, "{worst}");
}

#[test]
fn a_bad_network_does_not_interrupt_what_plays() {
    let mut world = World::new(8, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(10.0);
    world.loss = 0.3;
    for _ in 0..3600 * 20 {
        world.step();
        // Only chance keeps audio away this long now and then.
        let silence = world.now - world.programs[1].last_audio;
        assert!(silence < 1.5, "{}", world.now);
    }
}

#[test]
fn a_controller_sees_and_changes_connections() {
    let mut world = World::new(9, &[Stage, Daw, Listener, Stage]);
    world.start_all();
    world.add_controller(7);
    world.loss = 0.2;
    world.run(10.0);
    let controller = world.controller.as_ref().unwrap();
    assert_eq!(controller.found().count(), 4);
    assert!(controller.found().all(|found| !found.records.is_empty()));

    world.give(1, Some(0), 0);
    assert_eq!(world.outcome(), Outcome::Ok);
    world.time_to_play(1);
    world.give(2, Some(1), 0);
    assert_eq!(world.outcome(), Outcome::Ok);
    world.time_to_play(2);
    // The same again changes nothing, whatever revision it expects.
    world.give(1, Some(0), 55);
    assert_eq!(world.outcome(), Outcome::Ok);
    assert_eq!(world.programs[1].saved.revision, 1);
    // An instruction based on old knowledge does not.
    world.give(1, Some(3), 0);
    assert_eq!(world.outcome(), Outcome::Changed);

    // Switching leaves no gap that is longer than the network's.
    world.loss = 0.0;
    world.run(3.0);
    world.give(1, Some(3), 1);
    for _ in 0..100 {
        world.step();
        assert!(world.plays(1));
    }
    assert_eq!(world.status(0).listeners.len(), 0);
    assert_eq!(world.status(3).listeners.len(), 1);

    world.give(1, None, 2);
    assert_eq!(world.outcome(), Outcome::Ok);
    world.run(1.0);
    assert!(!world.plays(1));
    assert_eq!(world.status(1).sink.status, SinkStatus::Idle);
    assert_eq!(world.programs[1].saved.wanted, None);
    // It survives a restart of everything.
    world.stop(2, true);
    world.stop(1, true);
    world.start_all();
    world.time_to_play(2);
}

#[test]
fn instructions_that_cannot_be_followed_say_why() {
    let mut world = World::new(10, &[Stage, Daw]);
    world.start_all();
    world.add_controller(7);
    world.run(3.0);
    let node = world.programs[1].node.as_mut().unwrap();
    node.set_computer("locked".into(), true);
    world.give(1, Some(0), 0);
    assert_eq!(world.outcome(), Outcome::Locked);
    let node = world.programs[1].node.as_mut().unwrap();
    node.set_computer("open".into(), false);
    // A stream that the source does not have.
    world.programs[0].role = Daw;
    world.give(1, Some(0), 0);
    assert_eq!(world.outcome(), Outcome::Ok);
    world.run(3.0);
    // Nobody offers that, so it is not even asked for.
    assert_eq!(world.status(1).sink.status, SinkStatus::Looking);
}

#[test]
fn only_so_many_receivers_are_served_and_the_first_stay() {
    let mut world = World::new(11, &[Daw, Listener, Listener, Listener, Listener, Listener]);
    for listener in 1..6 {
        world.want(listener, 0);
    }
    for index in 0..6 {
        world.start(index);
        world.run(3.0);
    }
    assert!((1..5).all(|listener| world.plays(listener)));
    assert!(!world.plays(5));
    let view = world.status(5).sink;
    assert_eq!(
        (view.status, view.reason),
        (SinkStatus::Refused, Some(Outcome::Busy))
    );
    // When one leaves, the other gets its place.
    world.stop(2, false);
    assert!(world.time_to_play(5) < 7.0);
}

#[test]
fn a_slow_adapter_is_not_overloaded() {
    let mut world = World::new(12, &[Stage, Daw, Daw]);
    world.want(1, 0);
    world.want(2, 0);
    world.start(0);
    let slow = Adapter {
        speed: 100_000_000,
        ..adapter(world.programs[0].ip, false)[0]
    };
    let node = world.programs[0].node.as_mut().unwrap();
    node.set_adapters(vec![slow]);
    world.start(1);
    world.run(3.0);
    world.start(2);
    world.run(10.0);
    assert!(world.plays(1) && !world.plays(2));
    assert_eq!(world.status(2).sink.reason, Some(Outcome::TooSlow));
}

#[test]
fn a_copied_computer_cannot_take_over_a_running_connection() {
    let mut world = World::new(13, &[Stage, Daw, Daw]);
    world.want(1, 0);
    world.want(2, 0);
    world.programs[2].device_id = world.programs[1].device_id;
    world.start(0);
    world.start(1);
    world.run(10.0);
    world.start(2);
    for _ in 0..2000 {
        world.step();
        assert!(world.plays(1));
    }
    assert_eq!(world.status(2).sink.reason, Some(Outcome::Duplicate));
}

#[test]
fn computers_without_or_with_another_code_stay_apart() {
    let mut world = World::new(14, &[Stage, Daw, Daw]);
    world.want(1, 0);
    world.want(2, 0);
    world.programs[1].key = KeyState::Ready(code(8).key());
    world.programs[2].key = KeyState::Unreadable;
    world.start_all();
    world.add_controller(7);
    world.run(30.0);
    assert!(world.media_to.is_empty());
    assert_eq!(world.programs[1].gate, Gate::Closed);
    assert_eq!(
        world.programs[2].gate,
        Gate::Closed,
        "must not accept anyone"
    );
    assert_eq!(world.status(2).sink.status, SinkStatus::Unreadable);
    let controller = world.controller.as_ref().unwrap();
    assert_eq!(controller.found().count(), 1);
    assert_eq!(controller.strangers().len(), 2);

    // The right code makes it work without a restart.
    let mut out = Vec::new();
    let node = world.programs[1].node.as_mut().unwrap();
    node.set_key(KeyState::Ready(code(7).key()), &mut out);
    world.act(1, out);
    assert!(world.time_to_play(1) < 1.0);

    // And a computer that was never set up works as it always did.
    world.stop(2, true);
    world.programs[2].key = KeyState::Missing;
    world.start(2);
    world.run(0.1);
    assert_eq!(world.programs[2].gate, Gate::Anyone);
}

/// Somebody on the network who records everything, and can send anything from any
/// address, but does not have the code.
#[test]
fn recordings_and_forgeries_change_nothing() {
    let mut world = World::new(15, &[Stage, Daw, Listener]);
    world.start_all();
    world.add_controller(7);
    world.run(3.0);
    world.give(1, Some(0), 0);
    assert_eq!(world.outcome(), Outcome::Ok);
    world.give(2, Some(1), 0);
    assert_eq!(world.outcome(), Outcome::Ok);
    world.run(5.0);
    world.give(2, None, 1);
    assert_eq!(world.outcome(), Outcome::Ok);
    world.run(120.0);
    let record = world.record.clone();
    let addresses: Vec<_> = (0..3)
        .map(|i| SocketAddrV4::new(world.programs[i].ip, world.programs[i].port))
        .collect();
    let victim = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 200), 47_800);

    for restart in [false, true] {
        if restart {
            for index in 0..3 {
                world.stop(index, true);
                world.start(index);
            }
            world.run(5.0);
        }
        for (n, (to, from, packet)) in record.iter().enumerate() {
            let source = [*from, victim][n % 2];
            for target in 0..3 {
                if to.port() == 0 || world.who_has(*to) == Some(target) {
                    world.arrive(target, source, Parcel::Control(packet.clone()));
                }
            }
            if n % 20 == 0 {
                world.step();
                assert!(world.plays(1), "interrupted by packet {n}");
            }
        }
        world.run(3.0);
        assert!(world.plays(1));
        assert!(!world.plays(2), "an old instruction was followed");
        assert_eq!(world.programs[2].saved.revision, 2);
        assert!(!world.media_to.contains_key(&victim));
        assert_eq!(world.status(0).listeners.len(), 1);
    }

    // Every packet with every bit changed, and cut short at every length.
    let mut kinds: Vec<&Vec<u8>> = Vec::new();
    for (_, _, packet) in record.iter().rev() {
        let kind = |p: &[u8]| (p[5], p.get(54..56).map(<[u8]>::to_vec));
        if !kinds.iter().any(|k| kind(k) == kind(packet)) {
            kinds.push(packet);
        }
    }
    assert!(kinds.len() >= 8);
    let before = world.status(1);
    for packet in kinds {
        for bit in 0..packet.len() * 8 {
            let mut changed = packet.clone();
            changed[bit / 8] ^= 1 << (bit % 8);
            for target in 0..3 {
                let from = addresses[(target + 1) % 3];
                world.arrive(target, from, Parcel::Control(changed.clone()));
            }
        }
        for length in 0..packet.len() {
            for target in 0..3 {
                world.arrive(
                    target,
                    addresses[0],
                    Parcel::Control(packet[..length].to_vec()),
                );
            }
        }
    }
    assert_eq!(world.status(1), before);
    assert_eq!(world.programs[2].saved.revision, 2);
}

/// Somebody who passes packets on between two computers, and so seems to be each of
/// them to the other.
#[test]
fn nobody_can_stand_in_the_middle() {
    let mut world = World::new(16, &[Stage, Daw]);
    world.want(1, 0);
    let middle = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 66), 47_802);
    // The worst case: the receiver believes that the source was last there.
    world.programs[1].saved.wanted.as_mut().unwrap().address = Some(middle);
    world.start_all();
    // And the two cannot hear each other's announcements.
    let stage = SocketAddrV4::new(world.programs[0].ip, 47_802);
    let daw = SocketAddrV4::new(world.programs[1].ip, 47_800);
    for _ in 0..2000 {
        world.now += STEP;
        for index in [0, 1] {
            let mut out = Vec::new();
            let node = world.programs[index].node.as_mut().unwrap();
            node.poll(world.now, false, &mut out);
            for action in out {
                match action {
                    Action::Send { to, packet } => {
                        // Whatever goes to the middle is passed on, from the middle
                        // and also with the sender's own address.
                        let (next, seems) = if index == 1 { (0, daw) } else { (1, stage) };
                        if to == middle || to == stage || to == daw {
                            for from in [middle, seems] {
                                world.pass(next, from, &packet);
                            }
                        }
                    }
                    Action::Gate(gate) => world.programs[index].gate = gate,
                    Action::Targets(targets) => world.programs[index].targets = targets,
                    _ => {}
                }
            }
        }
        for target in &world.programs[0].targets {
            assert_ne!(target.address, middle);
        }
        if let Gate::Only { address, .. } = world.programs[1].gate {
            assert_ne!(address, middle);
        }
    }
}

impl World {
    /// Gives a program a packet, and the answers straight back to the other one.
    fn pass(&mut self, to: usize, from: SocketAddrV4, packet: &[u8]) {
        let mut out = Vec::new();
        let node = self.programs[to].node.as_mut().unwrap();
        node.receive(packet, from, self.now, &mut out);
        for action in out {
            match action {
                Action::Send { packet, .. } => {
                    let mut ignored = Vec::new();
                    let other = self.programs[1 - to].node.as_mut().unwrap();
                    other.receive(&packet, from, self.now, &mut ignored);
                    for action in ignored {
                        if let Action::Gate(gate) = action {
                            self.programs[1 - to].gate = gate;
                        }
                    }
                }
                Action::Gate(gate) => self.programs[to].gate = gate,
                Action::Targets(targets) => self.programs[to].targets = targets,
                _ => {}
            }
        }
    }
}

#[test]
fn floods_of_forged_packets_leave_connections_alone() {
    let mut world = World::new(17, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(5.0);
    let stranger = code(9).key();
    for n in 0..40_000_u32 {
        let from = SocketAddrV4::new(Ipv4Addr::from(0x0A00_0000 + n % 250), 47_802);
        let announcement = Announcement {
            device_id: 1,
            key_tag: code(7).key().tag,
            run_id: n,
            address: from,
            asking: true,
            leaving: n % 3 == 0,
            sources: 1,
            sinks: 1,
            revision: n,
            name: "fake".into(),
        };
        let packet = announcement.encode(|c| stranger.sign(c)).unwrap();
        world.arrive(1, from, Parcel::Control(packet));
        let hello = Message::Hello.encode(
            &Envelope {
                from_device: n.into(),
                to_device: 1,
                key_tag: code(7).key().tag,
                counter: 0,
                from_nonce: n.into(),
                to_nonce: 0,
                to_address: SocketAddrV4::new(world.programs[0].ip, 47_802),
            },
            |c| stranger.sign(c),
        );
        world.arrive(0, from, Parcel::Control(hello.unwrap()));
        if n % 100 == 0 {
            world.step();
            assert!(world.plays(1));
        }
    }
    // It can still start anew.
    world.stop(1, true);
    world.start(1);
    assert!(world.time_to_play(1) < 1.0);
}

/// The announcements that a program has broadcast, and whether each says goodbye.
fn announcements(world: &World, index: usize) -> Vec<(bool, Vec<u8>)> {
    let id = world.programs[index].device_id;
    let packets = world.record.iter().map(|(_, _, packet)| packet);
    let parsed = packets.filter_map(|packet| {
        let (announcement, _) = Announcement::parse(packet).ok()?;
        (announcement.device_id == id).then(|| (announcement.leaving, packet.clone()))
    });
    parsed.collect()
}

#[test]
fn repeated_goodbyes_hide_nobody() {
    for everything in [false, true] {
        let mut world = World::new(22, &[Stage, Daw]);
        world.start_all();
        world.run(5.0);
        world.stop(0, false);
        // What one earlier run has said, and then the source comes back.
        let mut old = announcements(&world, 0);
        assert!(old.iter().any(|(leaving, _)| *leaving));
        old.retain(|(leaving, _)| *leaving || everything);
        world.run(10.0);
        world.start(0);
        world.want(1, 0);
        world.stop(1, true);
        world.start(1);
        world.add_controller(7);
        let from = SocketAddrV4::new(world.programs[0].ip, 47_802);
        let (mut heard, mut requests) = (0, 0);
        for n in 0..1200 {
            for (_, packet) in &old {
                world.arrive(1, from, Parcel::Control(packet.clone()));
                world.arrive(CONTROLLER, from, Parcel::Control(packet.clone()));
            }
            world.record.clear();
            world.step();
            let to_source = world.record.iter().filter(|(to, _, _)| *to == from);
            requests += to_source.count();
            if n >= 40 {
                assert!(world.plays(1), "{everything} {n}");
                let found = world.controller.as_ref().unwrap().found();
                heard += usize::from(found.count() == 2);
            }
        }
        assert_eq!(heard, 1160, "{everything}");
        // In 60 seconds, two programs ask for something about once a second each.
        assert!(requests < 200, "{everything}: {requests}");
    }
}

/// Each run only ends itself, however many of them somebody has recorded.
#[test]
fn goodbyes_of_several_runs_hide_nobody() {
    let mut world = World::new(26, &[Stage, Daw]);
    world.want(1, 0);
    world.start(1);
    let mut old = Vec::new();
    for _ in 0..8 {
        world.record.clear();
        world.start(0);
        world.run(1.5);
        world.stop(0, false);
        let said = announcements(&world, 0);
        for leaving in [false, true] {
            old.push(said.iter().find(|(l, _)| *l == leaving).unwrap().1.clone());
        }
    }
    world.run(10.0);
    world.start(0);
    world.run(5.0);
    let from = SocketAddrV4::new(world.programs[0].ip, 47_802);
    for look in 0..10 {
        // Like each start of the program osa, this knows nothing yet.
        world.add_controller(7);
        for n in 0..100 {
            // Right after the source has announced itself, one of its old runs does.
            world.record.clear();
            world.step();
            if !announcements(&world, 0).is_empty() {
                let run = (n / 10 % 8) * 2;
                for packet in &old[run..run + 2] {
                    world.arrive(1, from, Parcel::Control(packet.clone()));
                    world.arrive(CONTROLLER, from, Parcel::Control(packet.clone()));
                }
            }
            let found = world.controller.as_ref().unwrap().found();
            assert!(n < 50 || found.count() == 2, "{look} {n}");
            assert!(world.plays(1), "{look} {n}");
        }
    }
}

/// The program osa and the DAW are on the same computer, so they share its places.
#[test]
fn a_recording_sent_to_a_controller_locks_nobody_out() {
    let mut world = World::new(27, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(5.0);
    let old = announcements(&world, 0).pop().unwrap().1;
    world.stop(0, true);
    world.start(0);
    world.run(70.0);
    let from = SocketAddrV4::new(world.programs[0].ip, 47_802);
    world.add_controller_as(world.programs[1].device_id, 7);
    world.record.clear();
    for _ in 0..400 {
        world.arrive(CONTROLLER, from, Parcel::Control(old.clone()));
        world.step();
    }
    let hellos = world.record.iter().filter(|(to, sender, packet)| {
        let hello = matches!(Message::parse(packet), Ok((_, Message::Hello, _)));
        (*to, *sender) == (from, CONTROLLER_ADDRESS) && hello
    });
    // 20 seconds, and at most one every 3 seconds. The first may be repeated.
    assert!(hellos.count() <= 9);
    world.controller = None;
    for _ in 0..800 {
        world.step();
        assert!(world.plays(1));
    }
    world.stop(1, true);
    world.start(1);
    assert!(world.time_to_play(1) < 3.0);
}

#[test]
fn announcements_of_crashed_runs_cause_no_flood() {
    let mut world = World::new(23, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(5.0);
    let old = announcements(&world, 0).pop().unwrap().1;
    world.stop(0, true);
    world.start(0);
    world.run(10.0);
    let from = SocketAddrV4::new(world.programs[0].ip, 47_802);
    world.record.clear();
    for _ in 0..1200 {
        world.arrive(1, from, Parcel::Control(old.clone()));
        world.step();
        assert!(world.plays(1));
    }
    let hellos = world.record.iter().filter(|(to, _, packet)| {
        *to == from && matches!(Message::parse(packet), Ok((_, Message::Hello, _)))
    });
    // At most one new conversation every 3 seconds.
    assert!(hellos.count() <= 21);
}

/// A computer may start many conversations. That must not make the source forget
/// one so soon that a recording of it works again.
#[test]
fn recorded_requests_do_not_work_after_many_conversations() {
    let mut world = World::new(24, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(3.0);
    let source = SocketAddrV4::new(world.programs[0].ip, 47_802);
    let old_address = SocketAddrV4::new(world.programs[1].ip, 47_800);
    let is_lease =
        |packet: &[u8]| matches!(Message::parse(packet), Ok((_, Message::Lease { .. }, _)));
    let record = world.record.iter().rev();
    let mut leases = record.filter(|(to, _, packet)| *to == source && is_lease(packet));
    let lease = leases.next().unwrap().2.clone();
    world.move_to(1, Ipv4Addr::new(10, 0, 0, 77));
    world.run(3.0);
    for n in 0..100 {
        // A new connection each time.
        world.move_to(1, Ipv4Addr::new(10, 0, 0, 100 + n));
        world.run(0.2);
        world.arrive(0, old_address, Parcel::Control(lease.clone()));
        let targets = &world.programs[0].targets;
        assert!(
            targets.iter().all(|target| target.address != old_address),
            "{n}"
        );
    }
    // Too many at once are refused, but not for long.
    world.run(70.0);
    assert!(world.plays(1));
}

#[test]
fn an_answer_to_something_else_is_not_taken_for_a_yes() {
    let mut world = World::new(25, &[Stage, Daw]);
    world.start_all();
    world.add_controller(7);
    world.run(5.0);
    // The instruction gets through, but it cannot be saved for now.
    world.save_slowly = true;
    world.give(1, Some(0), 0);
    world.run(2.0);
    assert_eq!(world.controller.as_ref().unwrap().outcome(), None);
    // Then the DAW is restarted, so all conversations start again.
    for crash in [true, false] {
        world.stop(1, crash);
        world.run(0.2);
        world.start(1);
        for _ in 0..600 {
            world.step();
            let outcome = world.controller.as_ref().unwrap().outcome();
            assert_eq!(outcome, None, "{crash}");
        }
    }
    world.save_slowly = false;
    world.stop(1, true);
    world.start(1);
    assert_eq!(world.outcome(), Outcome::Ok);
    assert!(world.programs[1].saved.wanted.is_some());
}

#[test]
fn the_last_address_is_remembered() {
    let mut world = World::new(18, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.run(5.0);
    let found = world.status(1).sink.address;
    assert_eq!(found, Some(SocketAddrV4::new(world.programs[0].ip, 47_802)));
    // The address is saved, so that the next start need not wait for anything.
    let saved = world.programs[1].saved.wanted.as_ref().unwrap();
    assert_eq!(saved.address, found);
    assert_eq!(world.programs[1].saved.revision, 0);
}

#[test]
fn what_a_program_says_is_complete() {
    let mut world = World::new(19, &[Stage, Daw]);
    world.want(1, 0);
    world.start_all();
    world.add_controller(7);
    world.run(6.0);
    let controller = world.controller.as_ref().unwrap();
    let stage = controller.found().find(|f| f.device_id == 1).unwrap();
    assert!(stage.records.contains(&Record::Name("computer 0".into())));
    assert!(stage.records.contains(&Record::Listener {
        stream_id: 0,
        sink_id: 0,
        device_id: 2,
    }));
    let daw = controller.found().find(|f| f.device_id == 2).unwrap();
    let playing = |r: &Record| matches!(r, Record::Sink(s) if s.status == SinkStatus::Playing);
    assert!(daw.records.iter().any(playing));
}

#[test]
fn settings_are_changed_once_even_if_packets_get_lost() {
    for seed in 0..20 {
        let mut world = World::new(300 + seed, &[Stage, Daw]);
        world.start_all();
        world.add_controller(7);
        world.loss = 0.3;
        world.run(5.0);
        // Names for more channels than fit in one packet.
        let names: Vec<_> = (1..=48)
            .map(|n| format!("A rather long channel name {n}"))
            .collect();
        for (part, labels) in names.chunks(32).enumerate() {
            let (first, labels) = (part as u16 * 32, labels.to_vec());
            let setting = Setting::Labels {
                stream_id: 0,
                first,
                labels,
            };
            assert_eq!(world.set(0, setting), Outcome::Ok);
        }
        let started = world.now;
        loop {
            world.step();
            let controller = world.controller.as_ref().unwrap();
            let stage = controller.found().find(|f| f.device_id == 1);
            if stage.is_some_and(|stage| stage.labels.len() == 48 && stage.knows_labels()) {
                break;
            }
            assert!(world.now - started < 60.0, "the names never arrive");
        }
        println!("{seed}: {:.1} s", world.now - started);
        let controller = world.controller.as_ref().unwrap();
        let stage = controller.found().find(|f| f.device_id == 1).unwrap();
        assert_eq!(stage.labels, names);
        assert_eq!(world.programs[0].settings.len(), 2);

        assert_eq!(world.set(0, Setting::Name("Hall".into())), Outcome::Ok);
        assert_eq!(world.set(0, Setting::Locked(true)), Outcome::Ok);
        let refused = world.set(0, Setting::Name("Other".into()));
        assert_eq!(refused, Outcome::Locked);
        // That is so already, and nobody has to unlock anything for it.
        assert_eq!(world.set(0, Setting::Name("Hall".into())), Outcome::Ok);
        assert_eq!(world.set(0, Setting::Locked(false)), Outcome::Ok);
        assert_eq!(world.programs[0].settings.len(), 5);
    }
}

#[test]
fn only_settings_that_make_sense_are_accepted() {
    let mut world = World::new(20, &[Stage, Daw]);
    world.start_all();
    world.add_controller(7);
    world.run(3.0);
    let delay = |sink_id, delay_ms| Setting::Delay { sink_id, delay_ms };
    // Nobody said yet that it can be changed.
    assert_eq!(world.set(1, delay(0, 100)), Outcome::Unsupported);
    let health = Health {
        sink_id: 0,
        adjustable: true,
        ..Health::default()
    };
    world.programs[1].node.as_mut().unwrap().set_health(health);
    assert_eq!(world.set(1, delay(0, 100)), Outcome::Ok);
    assert_eq!(world.programs[1].settings, [Save::Delay(100)]);
    assert_ne!(world.set(1, delay(0, 4)), Outcome::Ok);
    assert_ne!(world.set(1, delay(0, 501)), Outcome::Ok);
    assert_ne!(world.set(1, delay(1, 100)), Outcome::Ok);
    assert_ne!(world.set(0, delay(0, 100)), Outcome::Ok);
    let labels = Setting::Labels {
        stream_id: 5,
        first: 0,
        labels: vec!["x".into()],
    };
    assert_ne!(world.set(0, labels), Outcome::Ok);
    assert!(world.programs[0].settings.is_empty());
    assert_eq!(world.programs[1].settings.len(), 1);
}

#[test]
fn a_new_patch_does_not_interrupt_the_audio() {
    let mut world = World::new(21, &[Stage, Daw]);
    world.start_all();
    world.add_controller(7);
    world.run(3.0);
    world.give(1, Some(0), 0);
    assert_eq!(world.outcome(), Outcome::Ok);
    world.time_to_play(1);
    let connect = |patch: &[u16], revision| Connect {
        sink_id: 0,
        expected_revision: revision,
        source: Some(StreamRef {
            device_id: 1,
            stream_id: 0,
        }),
        name: "computer 0".into(),
        patch: patch.to_vec(),
    };
    for (revision, patch) in [(1, &[4, SILENT][..]), (2, &[1, 0]), (3, &[])] {
        let order = Order {
            device_id: 2,
            port: 47_800,
            message: Message::Connect(connect(patch, revision)),
        };
        let now = world.now;
        world.controller.as_mut().unwrap().give(order, now);
        assert_eq!(world.outcome(), Outcome::Ok);
        for _ in 0..40 {
            world.step();
            assert!(world.plays(1));
        }
        assert_eq!(world.programs[1].saved.patch, patch);
        let controller = world.controller.as_ref().unwrap();
        let daw = controller.found().find(|f| f.device_id == 2).unwrap();
        let record = Record::Patch {
            sink_id: 0,
            patch: patch.to_vec(),
        };
        assert!(daw.records.contains(&record));
    }
}

#[test]
fn audio_keeps_its_patch_until_the_next_one_is_there() {
    let mut world = World::new(28, &[Stage, Daw, Stage]);
    world.want(1, 0);
    world.programs[1].saved.patch = vec![4, 5];
    world.start(0);
    world.start(1);
    world.add_controller(7);
    world.time_to_play(1);
    let patch = |world: &World| {
        let node = world.programs[1].node.as_ref().unwrap();
        (node.playing_patch().to_vec(), node.patch().to_vec())
    };
    assert_eq!(patch(&world), (vec![4, 5], vec![4, 5]));
    // The next source is not there yet.
    world.give(1, Some(2), 0);
    assert_eq!(world.outcome(), Outcome::Ok);
    for _ in 0..200 {
        world.step();
        assert!(world.plays(1));
        assert_eq!(patch(&world), (vec![4, 5], vec![]));
    }
    world.start(2);
    let stream = world.stream(2);
    let started = world.now;
    loop {
        world.step();
        let gate = world.programs[1].gate;
        let new = matches!(gate, Gate::Only { stream: now, .. } if now == stream);
        let expected = if new { vec![] } else { vec![4, 5] };
        assert_eq!(patch(&world).0, expected);
        if new {
            break;
        }
        assert!(world.now - started < 10.0, "it never changes over");
    }
}

#[test]
fn an_instruction_that_was_given_up_is_not_carried_out_later() {
    let mut world = World::new(29, &[Stage, Daw]);
    world.start_all();
    world.add_controller(7);
    world.run(5.0);
    world.programs[1].connected = false;
    world.give(1, Some(0), 0);
    world.run(10.0);
    world.controller.as_mut().unwrap().cancel();
    world.programs[1].connected = true;
    world.run(20.0);
    assert_eq!(world.programs[1].saved.wanted, None);
    let controller = world.controller.as_ref().unwrap();
    assert!(controller.found().any(|found| found.device_id == 2));
}
