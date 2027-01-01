//! Looks at all programs of a system and gives them instructions.

use std::net::{Ipv4Addr, SocketAddrV4};

use osa_protocol::{Announcement, Connect, Message, Outcome, Record};

use crate::call::{Call, Greeting};
use crate::code::Key;
use crate::node::ANNOUNCE_EVERY;
use crate::peers::{Adapter, Peers};
use crate::{Action, Random};

/// How often to ask each program how it is doing.
const LOOK_EVERY: f64 = 1.0;
const RETRY_AFTER: f64 = 0.25;
/// A conversation without answers for this long has to start over.
const SILENT_AFTER: f64 = 1.5;
/// Announcements can be recordings, so they only start a new conversation this often.
const RESTART_GAP: f64 = 3.0;
const MAX_STRANGERS: usize = 32;

/// A program that was found, and what it said about itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub device_id: u64,
    pub port: u16,
    pub run_id: u32,
    pub name: String,
    pub sources: u16,
    pub sinks: u16,
    /// Empty until it has answered.
    pub records: Vec<Record>,
    pub address: Option<SocketAddrV4>,
}

/// A computer that runs OSA but does not belong to this system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stranger {
    pub device_id: u64,
    pub name: String,
    /// Whether it has a system code, which is then another one.
    pub has_key: bool,
}

enum Talk {
    Greeting(Greeting),
    Talking {
        call: Call,
        next: f64,
        answered: f64,
    },
}

struct Program {
    found: Found,
    talk: Talk,
    /// When an announcement may start the next conversation.
    next_restart: f64,
}

impl Program {
    /// Starts a new conversation. Its counters start at 1 again, so an answer in it
    /// must not be taken for one to an instruction in the old conversation.
    fn start_over(&mut self, nonce: u64, now: f64, order: &mut Option<Sent>) {
        let device_id = self.found.device_id;
        self.talk = Talk::Greeting(Greeting::new(device_id, nonce, now));
        if let Some(sent) = order
            && sent.is_for(&self.found)
        {
            sent.counters.clear();
            sent.next = now;
        }
    }
}

/// An instruction on its way.
#[derive(Clone, Debug)]
pub struct Order {
    pub device_id: u64,
    pub port: u16,
    pub connect: Connect,
}

struct Sent {
    order: Order,
    /// The counters of the packets that carried it.
    counters: Vec<u32>,
    next: f64,
    outcome: Option<Outcome>,
}

impl Sent {
    fn is_for(&self, found: &Found) -> bool {
        (self.order.device_id, self.order.port) == (found.device_id, found.port)
    }
}

pub struct Controller {
    device_id: u64,
    run_id: u32,
    port: u16,
    key: Option<Key>,
    adapters: Vec<Adapter>,
    random: Random,
    peers: Peers,
    programs: Vec<Program>,
    strangers: Vec<Stranger>,
    order: Option<Sent>,
    next_announcement: f64,
    announced: u32,
}

impl Controller {
    pub fn new(device_id: u64, port: u16, key: Option<Key>, mut random: Random, now: f64) -> Self {
        Self {
            device_id,
            run_id: random() as u32,
            port,
            key,
            adapters: Vec::new(),
            random,
            peers: Peers::default(),
            programs: Vec::new(),
            strangers: Vec::new(),
            order: None,
            next_announcement: now,
            announced: 0,
        }
    }

    pub fn set_adapters(&mut self, adapters: Vec<Adapter>) {
        self.adapters = adapters;
    }

    pub fn found(&self) -> impl Iterator<Item = &Found> {
        self.programs.iter().map(|program| &program.found)
    }

    pub fn strangers(&self) -> &[Stranger] {
        &self.strangers
    }

    /// Gives an instruction. It is repeated until there is an answer.
    pub fn give(&mut self, order: Order, now: f64) {
        self.order = Some(Sent {
            order,
            counters: Vec::new(),
            next: now,
            outcome: None,
        });
    }

    /// The answer to the last instruction.
    pub fn outcome(&self) -> Option<Outcome> {
        self.order.as_ref()?.outcome
    }

    pub fn receive(&mut self, packet: &[u8], from: SocketAddrV4, now: f64) {
        if let Ok((announcement, signed)) = Announcement::parse(packet) {
            if self.key.as_ref().is_some_and(|key| key.is_signed(signed)) {
                self.hear(&announcement, from, now);
            } else {
                self.meet_stranger(&announcement);
            }
            return;
        }
        let Ok((envelope, message, signed)) = Message::parse(packet) else {
            return;
        };
        let mine = |ip: &Ipv4Addr| self.adapters.iter().any(|a| a.address == *ip);
        let genuine = envelope.to_device == self.device_id
            && envelope.to_address.port() == self.port
            && mine(envelope.to_address.ip())
            && self.key.as_ref().is_some_and(|key| key.is_signed(signed));
        if !genuine {
            return;
        }
        for Program { found, talk, .. } in &mut self.programs {
            match (&mut *talk, &message) {
                (Talk::Greeting(greeting), Message::Welcome) => {
                    if from.port() == found.port
                        && let Some(call) = greeting.welcome(&envelope, from, self.device_id)
                    {
                        *talk = Talk::Talking {
                            call,
                            next: now,
                            answered: now,
                        };
                        return;
                    }
                }
                (
                    Talk::Talking { call, answered, .. },
                    Message::State {
                        request,
                        outcome,
                        run_id,
                        records,
                    },
                ) => {
                    if !call.accept(&envelope, from) {
                        continue;
                    }
                    *answered = now;
                    found.run_id = *run_id;
                    found.address = Some(from);
                    found.records.clone_from(records);
                    if let Some(sent) = &mut self.order
                        && sent.is_for(found)
                        && sent.counters.contains(request)
                    {
                        sent.outcome = Some(*outcome);
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    fn hear(&mut self, announcement: &Announcement, from: SocketAddrV4, now: f64) {
        let id = (announcement.device_id, announcement.address.port());
        let elsewhere = announcement.address.ip().is_loopback() && !from.ip().is_loopback();
        // Other controllers offer nothing.
        if elsewhere || announcement.sources | announcement.sinks == 0 {
            return;
        }
        let heard = self.peers.hear(announcement, now).is_some();
        let known = self
            .programs
            .iter_mut()
            .find(|program| (program.found.device_id, program.found.port) == id);
        match known {
            _ if !heard => {} // it is closing
            Some(program) => {
                if program.found.run_id != announcement.run_id && now >= program.next_restart {
                    program.next_restart = now + RESTART_GAP;
                    program.found.run_id = announcement.run_id;
                    program.start_over((self.random)(), now, &mut self.order);
                }
                program.found.name.clone_from(&announcement.name);
            }
            None => {
                let mut program = Program {
                    found: Found {
                        device_id: id.0,
                        port: id.1,
                        run_id: announcement.run_id,
                        name: announcement.name.clone(),
                        sources: announcement.sources,
                        sinks: announcement.sinks,
                        records: Vec::new(),
                        address: None,
                    },
                    talk: Talk::Greeting(Greeting::new(id.0, 0, now)),
                    next_restart: now,
                };
                // It may have been here before, and closed in the meantime.
                program.start_over((self.random)(), now, &mut self.order);
                self.programs.push(program);
            }
        }
    }

    fn meet_stranger(&mut self, announcement: &Announcement) {
        let stranger = Stranger {
            device_id: announcement.device_id,
            name: announcement.name.clone(),
            has_key: announcement.key_tag != 0,
        };
        let offers_something = announcement.sources | announcement.sinks != 0;
        if offers_something
            && !announcement.leaving
            && self.strangers.len() < MAX_STRANGERS
            && !self.strangers.contains(&stranger)
        {
            self.strangers.push(stranger);
        }
    }

    pub fn poll(&mut self, now: f64, out: &mut Vec<Action>) {
        self.peers.forget_old(now);
        let peers = &self.peers;
        self.programs.retain(|program| {
            let id = (program.found.device_id, program.found.port);
            peers.iter().any(|peer| (peer.device_id, peer.port) == id)
        });
        self.announce(now, out);
        let Some(key) = &self.key else { return };
        for program in &mut self.programs {
            let silent = matches!(&program.talk, Talk::Talking { next, answered, .. }
                if *next > *answered && now - *answered > SILENT_AFTER + LOOK_EVERY);
            if silent {
                program.start_over((self.random)(), now, &mut self.order);
            }
            let Program { found, talk, .. } = program;
            match talk {
                Talk::Greeting(greeting) => {
                    let is_it = |peer: &&crate::peers::Peer| {
                        (peer.device_id, peer.port) == (found.device_id, found.port)
                    };
                    let mut addresses: Vec<_> = self
                        .peers
                        .iter()
                        .find(is_it)
                        .map(|peer| peer.addresses().collect())
                        .unwrap_or_default();
                    addresses.sort_by_key(|a| Adapter::rank(&self.adapters, *a.ip()));
                    let hello = greeting.poll(now, &addresses, key, self.device_id);
                    out.extend(hello.map(|(to, packet)| Action::Send { to, packet }));
                }
                Talk::Talking {
                    call,
                    next,
                    answered,
                } => {
                    let to = call.address;
                    if let Some(sent) = &mut self.order
                        && sent.is_for(found)
                        && sent.outcome.is_none()
                        && now >= sent.next
                    {
                        let message = Message::Connect(sent.order.connect.clone());
                        if let Some(packet) = call.packet(key, &message) {
                            out.push(Action::Send { to, packet });
                            sent.counters.push(call.sent());
                            sent.next = now + RETRY_AFTER;
                        }
                    }
                    if now >= *next {
                        if let Some(packet) = call.packet(key, &Message::GetState) {
                            out.push(Action::Send { to, packet });
                        }
                        // Sooner if the last question was not answered.
                        let waiting = found.records.is_empty() || now - *answered > LOOK_EVERY;
                        *next = now + if waiting { RETRY_AFTER } else { LOOK_EVERY };
                    }
                }
            }
        }
    }

    /// Asks everybody to announce themselves, and lets them reach this program.
    fn announce(&mut self, now: f64, out: &mut Vec<Action>) {
        if now < self.next_announcement {
            return;
        }
        let asking = self.announced < 3;
        self.announced += 1;
        self.next_announcement = now + if asking { 0.5 } else { ANNOUNCE_EVERY };
        for adapter in &self.adapters {
            let Some(ip) = adapter.broadcast() else {
                continue;
            };
            let key = self.key.as_ref();
            let announcement = Announcement {
                device_id: self.device_id,
                key_tag: key.map_or(0, |key| key.tag),
                run_id: self.run_id,
                address: SocketAddrV4::new(adapter.address, self.port),
                asking,
                leaving: false,
                sources: 0,
                sinks: 0,
                revision: 0,
                name: String::new(),
            };
            let sign = |content: &[u8]| key.map_or([0; 16], |key| key.sign(content));
            if let Some(packet) = announcement.encode(sign) {
                out.push(Action::Broadcast { to: ip, packet });
            }
        }
    }
}
