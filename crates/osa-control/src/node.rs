//! Everything that one running OSA program does on the network, besides audio.

use std::net::{Ipv4Addr, SocketAddrV4};

use osa_protocol::{
    Announcement, Connect, Message, Outcome, Record, SinkRecord, SinkStatus, StreamRef,
};

use crate::call::{Answerer, LinkId};
use crate::peers::{Adapter, Peers};
use crate::sink::{Connection, Context, Sink, SinkConfig, SinkView, Wanted};
use crate::source::{Source, SourceConfig};
use crate::{Action, Gate, KeyState, Random};

/// Windows lets answers to a broadcast in for 3 to 4 seconds. Announcing more often
/// than that keeps the door open for other programs' announcements.
pub(crate) const ANNOUNCE_EVERY: f64 = 2.0;
const FIRST_ANNOUNCEMENTS: [f64; 2] = [0.25, 0.75];
/// Least time between announcements, however many others ask for.
const ANNOUNCE_GAP: f64 = 0.5;
/// Windows lets a program's packets in for 60 seconds after we sent it one.
const KNOCK_EVERY: f64 = 10.0;

#[derive(Clone, Debug)]
pub struct NodeConfig {
    pub device_id: u64,
    pub run_id: u32,
    /// The port that `Action::Send` sends from.
    pub port: u16,
    pub sink: Option<SinkConfig>,
    pub source: Option<SourceConfig>,
    /// Who may send audio before this computer has a system code.
    pub without_key: Gate,
}

/// What the program is doing, for people.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeStatus {
    pub sink: SinkView,
    /// The computers that get this program's audio: their ID, name and address.
    pub listeners: Vec<(u64, Option<String>, SocketAddrV4)>,
    /// What the computer that `sink` wants to hear is called now.
    pub source_name: Option<String>,
    pub has_key: bool,
}

struct Pending {
    link: LinkId,
    request: u32,
    connection: Connection,
}

pub struct Node {
    config: NodeConfig,
    random: Random,
    name: String,
    locked: bool,
    key: KeyState,
    adapters: Vec<Adapter>,
    peers: Peers,
    answerer: Answerer,
    sink: Option<Sink>,
    /// The saved connection cannot be read.
    unreadable: bool,
    source: Option<Source>,
    pending: Option<Pending>,
    audio_arrives: bool,
    revision: u32,
    last_view: Option<(SinkView, usize)>,
    last_announced: f64,
    next_announcement: f64,
    announced: usize,
    asking: bool,
}

impl Node {
    pub fn new(config: NodeConfig, mut random: Random, now: f64) -> Self {
        Self {
            answerer: Answerer::new(&mut random),
            sink: config.sink.map(Sink::new),
            source: config.source.clone().map(Source::new),
            config,
            random,
            name: String::new(),
            locked: false,
            key: KeyState::Unknown,
            adapters: Vec::new(),
            peers: Peers::default(),
            unreadable: false,
            pending: None,
            audio_arrives: false,
            revision: 0,
            last_view: None,
            last_announced: f64::NEG_INFINITY,
            next_announcement: now,
            announced: 0,
            asking: true,
        }
    }

    /// What this computer is called, and whether its connections may be changed.
    pub fn set_computer(&mut self, name: String, locked: bool) {
        if osa_protocol::name_is_valid(&name) {
            self.name = name;
        }
        self.locked = locked;
    }

    pub fn set_key(&mut self, key: KeyState, out: &mut Vec<Action>) {
        let same = match (&self.key, &key) {
            (KeyState::Ready(old), KeyState::Ready(new)) => old == new,
            (KeyState::Missing, KeyState::Missing) => true,
            (KeyState::Unreadable, KeyState::Unreadable) => true,
            _ => false,
        };
        if same {
            return;
        }
        // Nothing that was agreed with the old key counts any more.
        self.key = key;
        self.peers.clear();
        self.answerer.clear();
        self.pending = None;
        self.asking = true;
        self.next_announcement = f64::NEG_INFINITY;
        if let Some(source) = &mut self.source {
            source.leases.clear();
            out.push(Action::Targets(Vec::new()));
        }
        if let Some(sink) = &mut self.sink
            && !sink.config.manual
        {
            sink.drop_connection();
            let gate = match self.key {
                // Only if it was never set up. If the key cannot be read, accepting
                // anyone would undo the protection without a word.
                KeyState::Missing => self.config.without_key,
                _ => Gate::Closed,
            };
            out.push(Action::Gate(gate));
        }
    }

    pub fn set_adapters(&mut self, adapters: Vec<Adapter>) {
        let addresses = |list: &[Adapter]| {
            let mut addresses: Vec<_> = list.iter().map(|a| a.address).collect();
            addresses.sort();
            addresses
        };
        let changed = addresses(&self.adapters) != addresses(&adapters);
        self.adapters = adapters;
        if changed {
            self.next_announcement = f64::NEG_INFINITY;
            if let Some(sink) = &mut self.sink {
                sink.moved();
            }
        }
    }

    /// Sets what was saved to disk: None if that cannot be read. Returns whether it is
    /// known now.
    pub fn set_connection(&mut self, connection: Option<Connection>) -> bool {
        if self.pending.is_some() {
            return false; // somebody is replacing it
        }
        self.unreadable = connection.is_none();
        if let Some(sink) = &mut self.sink {
            sink.connection = connection.unwrap_or_default();
        }
        !self.unreadable
    }

    /// The source's device started giving audio, or stopped if `session_id` is 0.
    pub fn set_session(&mut self, session_id: u32, channels: u16, out: &mut Vec<Action>) {
        let (Some(source), Some(key)) = (&mut self.source, self.key.key()) else {
            if let Some(source) = &mut self.source {
                source.session_id = session_id;
                source.config.channels = channels;
            }
            return;
        };
        source.session_id = session_id;
        source.config.channels = channels;
        // Receivers would find out by themselves, but later.
        for lease in &source.leases {
            let grant = source.grant(0, lease.sink_id, Outcome::Ok, self.config.run_id);
            let me = self.config.device_id;
            let packet = self
                .answerer
                .packet(lease.link, key, me, &Message::Grant(grant));
            out.extend(packet.map(|(to, packet)| Action::Send { to, packet }));
        }
    }

    fn with_sink(
        &mut self,
        now: f64,
        out: &mut Vec<Action>,
        work: impl FnOnce(&mut Sink, &mut Context<'_>),
    ) {
        if let (Some(sink), Some(key)) = (&mut self.sink, self.key.key()) {
            let mut context = Context {
                now,
                me: self.config.device_id,
                run_id: self.config.run_id,
                key,
                peers: &self.peers,
                adapters: &self.adapters,
                random: &mut self.random,
                out,
            };
            work(sink, &mut context);
        }
    }

    fn is_mine(&self, address: SocketAddrV4) -> bool {
        address.port() == self.config.port
            && self.adapters.iter().any(|a| a.address == *address.ip())
    }

    /// Takes a packet that arrived on the discovery port or the program's own.
    /// Anyone can send anything here.
    pub fn receive(&mut self, packet: &[u8], from: SocketAddrV4, now: f64, out: &mut Vec<Action>) {
        if let Ok((announcement, signed)) = Announcement::parse(packet) {
            let genuine = self.key.key().is_some_and(|key| key.is_signed(signed));
            if genuine {
                self.hear(&announcement, from, now, out);
            } else if announcement.asking && announcement.key_tag == 0 {
                // A computer that is being set up wants to know who is here.
                self.announce_soon(now);
            }
            return;
        }
        let Ok((envelope, message, signed)) = Message::parse(packet) else {
            return;
        };
        let genuine = envelope.to_device == self.config.device_id
            && self.is_mine(envelope.to_address)
            && self.key.key().is_some_and(|key| key.is_signed(signed));
        if !genuine {
            return;
        }
        match message {
            Message::Hello => {
                let key = self.key.key();
                let welcome = key.and_then(|key| self.answerer.welcome(&envelope, from, now, key));
                out.extend(welcome.map(|packet| Action::Send { to: from, packet }));
            }
            Message::Welcome => self.with_sink(now, out, |sink, context| {
                sink.welcome(&envelope, from, context);
            }),
            Message::Grant(grant) => {
                let mut moved = false;
                self.with_sink(now, out, |sink, context| {
                    moved = sink.grant(&envelope, from, &grant, context);
                });
                if moved
                    && self.pending.is_none()
                    && let Some(sink) = &self.sink
                {
                    out.push(Action::Save(sink.connection.clone()));
                }
            }
            Message::State { .. } => {}
            Message::Lease { .. }
            | Message::Release { .. }
            | Message::GetState
            | Message::Connect(_) => {
                if let Some(link) = self.answerer.accept(&envelope, from, now) {
                    self.answer(link, envelope.counter, message, from, now, out);
                }
            }
        }
    }

    fn hear(
        &mut self,
        announcement: &Announcement,
        from: SocketAddrV4,
        now: f64,
        out: &mut Vec<Action>,
    ) {
        let local = |address: &Ipv4Addr| address.is_loopback();
        if (announcement.device_id, announcement.address.port())
            == (self.config.device_id, self.config.port)
            || local(announcement.address.ip()) && !local(from.ip())
        {
            return;
        }
        if announcement.asking {
            self.announce_soon(now);
        }
        let (device_id, port) = (announcement.device_id, announcement.address.port());
        let Some((peer, new)) = self.peers.hear(announcement, now) else {
            if announcement.leaving
                && let Some(sink) = &mut self.sink
            {
                sink.heard_goodbye(device_id, port, announcement.run_id, now);
            }
            return;
        };
        if now - peer.knocked >= KNOCK_EVERY {
            peer.knocked = now;
            // So that our firewall lets its first packet in.
            let to = announcement.address;
            let adapter = self.adapters.iter().find(|a| a.reaches(*to.ip()));
            if let Some(adapter) = adapter.copied()
                && let Some(packet) = self.announcement(adapter.address, false, false)
            {
                out.push(Action::Send { to, packet });
            }
        }
        if new && let Some(sink) = &mut self.sink {
            sink.heard_news(device_id, port, now);
        }
    }

    fn answer(
        &mut self,
        link: LinkId,
        request: u32,
        message: Message,
        from: SocketAddrV4,
        now: f64,
        out: &mut Vec<Action>,
    ) {
        match message {
            Message::Lease {
                stream_id,
                sink_id,
                run_id,
            } => {
                let grant = match &mut self.source {
                    Some(source) if source.config.stream_id == stream_id => {
                        let adapters = &self.adapters;
                        let outcome = source.lease(link, sink_id, run_id, from, now, adapters);
                        if outcome == Outcome::Ok {
                            out.push(Action::Targets(source.targets()));
                        }
                        source.grant(request, sink_id, outcome, self.config.run_id)
                    }
                    _ => {
                        let config = SourceConfig {
                            stream_id,
                            name: String::new(),
                            channels: 0,
                            sample_rate: 0,
                        };
                        let nothing = Source::new(config);
                        nothing.grant(request, sink_id, Outcome::Unknown, self.config.run_id)
                    }
                };
                self.reply(link, &Message::Grant(grant), out);
            }
            Message::Release { stream_id, sink_id } => {
                if let Some(source) = &mut self.source
                    && source.config.stream_id == stream_id
                    && source.release(link, sink_id)
                {
                    out.push(Action::Targets(source.targets()));
                }
            }
            Message::GetState => self.reply_state(link, request, Outcome::Ok, now, out),
            Message::Connect(connect) => match self.check_connect(&connect) {
                Ok(connection) if self.pending.is_none() => {
                    out.push(Action::Save(connection.clone()));
                    self.pending = Some(Pending {
                        link,
                        request,
                        connection,
                    });
                }
                // Another change is being saved. The sender asks again.
                Ok(_) => {}
                Err(outcome) => self.reply_state(link, request, outcome, now, out),
            },
            _ => {}
        }
    }

    /// Whether it is what this very program sends. Playing that would howl.
    fn is_own_stream(&self, stream: Option<StreamRef>) -> bool {
        let source = self.source.as_ref();
        let own = source.map(|source| StreamRef {
            device_id: self.config.device_id,
            stream_id: source.config.stream_id,
        });
        own.is_some() && own == stream
    }

    /// Returns the connection to save, or what to answer right away.
    fn check_connect(&self, connect: &Connect) -> Result<Connection, Outcome> {
        let Some(sink) = &self.sink else {
            return Err(Outcome::Unknown);
        };
        let wanted = sink.connection.wanted.as_ref();
        if sink.config.sink_id != connect.sink_id {
            Err(Outcome::Unknown)
        } else if sink.config.manual {
            Err(Outcome::Manual)
        } else if connect.patched || self.is_own_stream(connect.source) {
            Err(Outcome::Unsupported)
        } else if wanted.map(|wanted| wanted.stream) == connect.source && !self.unreadable {
            Err(Outcome::Ok) // already so, perhaps because our answer was lost
        } else if self.locked {
            Err(Outcome::Locked)
        } else if sink.connection.revision != connect.expected_revision {
            Err(Outcome::Changed)
        } else {
            let wanted = connect.source.map(|stream| Wanted {
                stream,
                name: connect.name.clone(),
                address: None,
            });
            Ok(Connection {
                revision: sink.connection.revision.wrapping_add(1),
                wanted,
            })
        }
    }

    /// A connection was written to disk, or could not be.
    pub fn saved(&mut self, revision: u32, ok: bool, now: f64, out: &mut Vec<Action>) {
        let is_it = |pending: &mut Pending| pending.connection.revision == revision;
        let Some(pending) = self.pending.take_if(is_it) else {
            return;
        };
        if ok {
            self.unreadable = false;
            let connection = pending.connection;
            self.with_sink(now, out, |sink, context| sink.connect(connection, context));
        }
        let outcome = if ok { Outcome::Ok } else { Outcome::NotSaved };
        self.reply_state(pending.link, pending.request, outcome, now, out);
    }

    fn reply(&mut self, link: LinkId, message: &Message, out: &mut Vec<Action>) {
        if let Some(key) = self.key.key() {
            let me = self.config.device_id;
            let packet = self.answerer.packet(link, key, me, message);
            out.extend(packet.map(|(to, packet)| Action::Send { to, packet }));
        }
    }

    fn reply_state(
        &mut self,
        link: LinkId,
        request: u32,
        outcome: Outcome,
        now: f64,
        out: &mut Vec<Action>,
    ) {
        let mut records = vec![Record::Name(self.name.clone())];
        if let Some(source) = &self.source {
            records.push(Record::Source {
                stream_id: source.config.stream_id,
                channels: source.config.channels,
                running: source.session_id != 0,
                sample_rate: source.config.sample_rate,
                name: source.config.name.clone(),
            });
            records.extend(source.leases.iter().map(|lease| Record::Listener {
                stream_id: source.config.stream_id,
                sink_id: lease.sink_id,
                device_id: lease.device_id,
            }));
        }
        if let Some(sink) = &self.sink {
            let view = self.sink_view(sink, now);
            let wanted = view.wanted;
            records.push(Record::Sink(SinkRecord {
                sink_id: sink.config.sink_id,
                channels: sink.config.channels,
                status: view.status,
                reason: view.reason.unwrap_or(Outcome::Ok),
                locked: self.locked,
                revision: sink.connection.revision,
                wanted: wanted.as_ref().map(|wanted| wanted.stream),
                wanted_name: wanted.map(|wanted| wanted.name).unwrap_or_default(),
            }));
        }
        let message = Message::State {
            request,
            outcome,
            run_id: self.config.run_id,
            records,
        };
        self.reply(link, &message, out);
    }

    fn sink_view(&self, sink: &Sink, now: f64) -> SinkView {
        let mut view = sink.view(now, self.audio_arrives);
        if (self.unreadable || matches!(self.key, KeyState::Unreadable)) && !sink.config.manual {
            view.status = SinkStatus::Unreadable;
        }
        view
    }

    /// Audio from the source arrives, but it belongs to an unknown session.
    pub fn unknown_session(&mut self, now: f64) {
        if let Some(sink) = &mut self.sink {
            sink.unknown_session(now);
        }
    }

    fn announce_soon(&mut self, now: f64) {
        let soon = (self.last_announced + ANNOUNCE_GAP).max(now);
        self.next_announcement = self.next_announcement.min(soon);
    }

    fn announcement(&self, address: Ipv4Addr, asking: bool, leaving: bool) -> Option<Vec<u8>> {
        let bit = |id: u16| 1_u16.checked_shl(id.into()).unwrap_or(0);
        let key = self.key.key();
        let announcement = Announcement {
            device_id: self.config.device_id,
            key_tag: key.map_or(0, |key| key.tag),
            run_id: self.config.run_id,
            address: SocketAddrV4::new(address, self.config.port),
            asking,
            leaving,
            sources: self
                .source
                .as_ref()
                .map_or(0, |source| bit(source.config.stream_id)),
            sinks: self
                .sink
                .as_ref()
                .map_or(0, |sink| bit(sink.config.sink_id)),
            revision: self.revision,
            name: self.name.clone(),
        };
        announcement.encode(|content| key.map_or([0; 16], |key| key.sign(content)))
    }

    fn announce(&mut self, asking: bool, leaving: bool, out: &mut Vec<Action>) {
        for adapter in &self.adapters {
            if let Some(ip) = adapter.broadcast()
                && let Some(packet) = self.announcement(adapter.address, asking, leaving)
            {
                out.push(Action::Broadcast { to: ip, packet });
            }
        }
    }

    /// Does what is due. Call this at least every 50 ms.
    pub fn poll(&mut self, now: f64, audio_arrives: bool, out: &mut Vec<Action>) {
        self.audio_arrives = audio_arrives;
        self.peers.forget_old(now);
        if let Some(source) = &mut self.source
            && source.expire(now)
        {
            out.push(Action::Targets(source.targets()));
        }
        self.with_sink(now, out, |sink, context| sink.poll(context));

        let view = self.sink.as_ref().map(|sink| self.sink_view(sink, now));
        let listeners = self.source.as_ref().map_or(0, |s| s.leases.len());
        let view = view.map(|view| (view, listeners));
        if view != self.last_view {
            self.last_view = view;
            self.revision = self.revision.wrapping_add(1);
        }
        // Until the key has been looked up, nobody could tell whose packet it is.
        if now >= self.next_announcement && !matches!(self.key, KeyState::Unknown) {
            self.announce(self.asking, false, out);
            self.asking = false;
            self.last_announced = now;
            let wait = FIRST_ANNOUNCEMENTS.get(self.announced);
            let spread = 0.9 + 0.2 * ((self.random)() % 1000) as f64 / 1000.0;
            self.announced += 1;
            self.next_announcement = now + wait.map_or(ANNOUNCE_EVERY * spread, |&wait| wait);
        }
    }

    /// The other ends of all connections, whose packets matter most.
    pub fn friends(&self) -> Vec<SocketAddrV4> {
        let listeners = self.source.iter().flat_map(Source::targets);
        let listeners = listeners.map(|target| target.address);
        let source = self.sink.as_ref().and_then(Sink::other_end);
        listeners.chain(source).collect()
    }

    /// Says goodbye. Nobody waits for an answer to this.
    pub fn stop(&mut self, now: f64, out: &mut Vec<Action>) {
        self.with_sink(now, out, |sink, context| sink.hang_up(context));
        self.announce(false, true, out);
    }

    pub fn status(&self, now: f64) -> NodeStatus {
        let sink = self.sink.as_ref().map(|sink| self.sink_view(sink, now));
        let sink = sink.unwrap_or_default();
        let wanted = sink.wanted.as_ref();
        let source_name = wanted.and_then(|w| self.peers.name_of(w.stream.device_id));
        let listeners = self.source.as_ref().map(|source| {
            let leases = source.leases.iter().zip(source.targets());
            let listener = leases.map(|(lease, target)| {
                let name = self.peers.name_of(lease.device_id).map(str::to_owned);
                (lease.device_id, name, target.address)
            });
            listener.collect()
        });
        NodeStatus {
            source_name: source_name.map(str::to_owned),
            sink,
            listeners: listeners.unwrap_or_default(),
            has_key: self.key.key().is_some(),
        }
    }
}
