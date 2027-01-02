//! Looks at all programs of a system and gives them instructions.

use std::net::{Ipv4Addr, SocketAddrV4};

use osa_protocol::{Announcement, Message, Outcome, Record};

use crate::call::{Call, Greeting};
use crate::code::Key;
use crate::node::ANNOUNCE_EVERY;
use crate::peers::{Adapter, Peers};
use crate::{Action, Random};

/// How often to ask each program how it is doing, unless told otherwise.
const LOOK_EVERY: f64 = 1.0;
const RETRY_AFTER: f64 = 0.25;
/// A conversation without answers for this long has to start over.
const SILENT_AFTER: f64 = 1.5;
/// Announcements can be recordings, so they only start a new conversation this often.
const RESTART_GAP: f64 = 3.0;
const MAX_STRANGERS: usize = 32;
/// A stranger that was quiet for this long has gone.
const FORGET_STRANGERS: f64 = 10.0;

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
    /// What people call the channels of its stream.
    pub labels: Vec<String>,
    /// Which ones those are.
    labels_revision: Option<u32>,
    pub address: Option<SocketAddrV4>,
}

impl Found {
    /// A program that was found a moment ago.
    pub fn new(announcement: &Announcement) -> Self {
        Self {
            device_id: announcement.device_id,
            port: announcement.address.port(),
            run_id: announcement.run_id,
            name: announcement.name.clone(),
            sources: announcement.sources,
            sinks: announcement.sinks,
            records: Vec::new(),
            labels: Vec::new(),
            labels_revision: None,
            address: None,
        }
    }

    /// Whether `labels` are the latest ones.
    pub fn knows_labels(&self) -> bool {
        names_of(&self.records).is_none_or(|(_, now)| self.labels_revision == Some(now))
    }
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

/// The names of a stream's channels, which may take several packets.
#[derive(Default)]
struct Names {
    /// Those on their way, and which they are.
    partial: Vec<String>,
    revision: u32,
    next_ask: f64,
}

struct Program {
    found: Found,
    names: Names,
    talk: Talk,
    /// When an announcement may start the next conversation.
    next_restart: f64,
}

impl Program {
    /// Starts a new conversation. Its counters start at 1 again, so an answer in it
    /// must not be taken for one to an instruction in the old conversation.
    fn start_over(&mut self, nonce: u64, now: f64, order: &mut Option<Sent>) {
        let device_id = self.found.device_id;
        self.names = Names::default();
        self.found.labels_revision = None;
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
    /// Either `Connect` or `Set`.
    pub message: Message,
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
    /// With the time when each was last heard.
    strangers: Vec<(Stranger, f64)>,
    look_every: f64,
    order: Option<Sent>,
    /// The programs that said goodbye. All others that are gone broke down, or lost the
    /// network.
    goodbyes: Vec<(u64, u16)>,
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
            look_every: LOOK_EVERY,
            order: None,
            goodbyes: Vec::new(),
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

    pub fn strangers(&self) -> Vec<&Stranger> {
        self.strangers
            .iter()
            .map(|(stranger, _)| stranger)
            .collect()
    }

    /// Whether a program that is gone was closed by somebody.
    pub fn said_goodbye(&self, device_id: u64, port: u16) -> bool {
        self.goodbyes.contains(&(device_id, port))
    }

    /// Asks each program this often how it is doing, in seconds.
    pub fn look_every(&mut self, seconds: f64) {
        self.look_every = seconds;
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

    /// Forgets the last instruction. Otherwise a program that comes back after an hour
    /// would still be told to do it.
    pub fn cancel(&mut self) {
        self.order = None;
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
                self.meet_stranger(&announcement, now);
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
        for program in &mut self.programs {
            let Program {
                found, talk, names, ..
            } = program;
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
                (
                    Talk::Talking { call, answered, .. },
                    Message::Labels {
                        revision,
                        first,
                        labels,
                        ..
                    },
                ) => {
                    if !call.accept(&envelope, from) {
                        continue;
                    }
                    *answered = now;
                    if names.revision != *revision {
                        names.partial.clear();
                        names.revision = *revision;
                    }
                    if names.partial.len() != usize::from(*first) {
                        // An answer that came twice, or to an older question.
                    } else if labels.is_empty() {
                        found.labels = std::mem::take(&mut names.partial);
                        found.labels_revision = Some(*revision);
                    } else {
                        names.partial.extend_from_slice(labels);
                        names.next_ask = now;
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
        let is_known = |program: &Program| (program.found.device_id, program.found.port) == id;
        if heard {
            self.goodbyes.retain(|known| *known != id);
        } else if announcement.leaving
            && !self.said_goodbye(id.0, id.1)
            && self.programs.iter().any(is_known)
        {
            self.goodbyes.push(id);
        }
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
                    found: Found::new(announcement),
                    names: Names::default(),
                    talk: Talk::Greeting(Greeting::new(id.0, 0, now)),
                    next_restart: now,
                };
                // It may have been here before, and closed in the meantime.
                program.start_over((self.random)(), now, &mut self.order);
                self.programs.push(program);
            }
        }
    }

    fn meet_stranger(&mut self, announcement: &Announcement, now: f64) {
        let stranger = Stranger {
            device_id: announcement.device_id,
            name: announcement.name.clone(),
            has_key: announcement.key_tag != 0,
        };
        let offers_something = announcement.sources | announcement.sinks != 0;
        let known = self
            .strangers
            .iter()
            .position(|(known, _)| *known == stranger);
        match known {
            Some(index) if announcement.leaving => drop(self.strangers.remove(index)),
            Some(index) => self.strangers[index].1 = now,
            None if offers_something
                && !announcement.leaving
                && self.strangers.len() < MAX_STRANGERS =>
            {
                self.strangers.push((stranger, now));
            }
            None => {}
        }
    }

    pub fn poll(&mut self, now: f64, out: &mut Vec<Action>) {
        self.peers.forget_old(now);
        let fresh = |(_, heard): &(_, f64)| now - heard < FORGET_STRANGERS;
        self.strangers.retain(fresh);
        let look_every = self.look_every;
        let peers = &self.peers;
        self.programs.retain(|program| {
            let id = (program.found.device_id, program.found.port);
            peers.iter().any(|peer| (peer.device_id, peer.port) == id)
        });
        self.announce(now, out);
        let Some(key) = &self.key else { return };
        for program in &mut self.programs {
            let silent = matches!(&program.talk, Talk::Talking { next, answered, .. }
                if *next > *answered && now - *answered > SILENT_AFTER + look_every);
            if silent {
                program.start_over((self.random)(), now, &mut self.order);
            }
            let Program {
                found, talk, names, ..
            } = program;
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
                        let message = sent.order.message.clone();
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
                        let waiting = found.records.is_empty() || now - *answered > look_every;
                        *next = now + if waiting { RETRY_AFTER } else { look_every };
                    }
                    if let Some((stream_id, _)) = names_of(&found.records)
                        && !found.knows_labels()
                        && now >= names.next_ask
                    {
                        names.next_ask = now + RETRY_AFTER;
                        let first = names.partial.len() as u16;
                        let question = Message::GetLabels { stream_id, first };
                        if let Some(packet) = call.packet(key, &question) {
                            out.push(Action::Send { to, packet });
                        }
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

/// The stream of a program whose channels can have names, and which ones those are now.
fn names_of(records: &[Record]) -> Option<(u16, u32)> {
    let stream = records.iter().find_map(|record| match record {
        Record::Source { stream_id, .. } => Some(*stream_id),
        _ => None,
    });
    let revision = records.iter().find_map(|record| match record {
        Record::Program(program) => Some(program.labels_revision),
        _ => None,
    });
    stream.zip(revision)
}
