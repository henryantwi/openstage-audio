//! Everything that one running OSA program does on the network, besides audio.

use std::net::{Ipv4Addr, SocketAddrV4};

use osa_protocol::{
    Announcement, Connect, Health, Level, LevelsOf, Message, NO_LEVEL, Outcome, Program, Record,
    SILENT, Setting, SinkRecord, SinkStatus, StreamRef,
};

use crate::call::{Answerer, LinkId};
use crate::peers::{Adapter, Peers};
use crate::sink::{Connection, Context, Sink, SinkConfig, SinkView, Wanted};
use crate::source::{Source, SourceConfig};
use crate::{Action, Gate, KeyState, Random, Save};

/// Windows lets answers to a broadcast in for 3 to 4 seconds. Announcing more often
/// than that keeps the door open for other programs' announcements.
pub(crate) const ANNOUNCE_EVERY: f64 = 2.0;
const FIRST_ANNOUNCEMENTS: [f64; 2] = [0.25, 0.75];
/// Least time between announcements, however many others ask for.
const ANNOUNCE_GAP: f64 = 0.5;
/// Windows lets a program's packets in for 60 seconds after we sent it one.
const KNOCK_EVERY: f64 = 10.0;
/// How long a peak level is shown.
const LEVEL_SECONDS: f64 = 1.0;
/// The most levels that fit in a State with everything else.
const MAX_LEVELS: usize = 256;
/// The most channels of a destination that can be patched, and how many channels of a
/// source there are to choose from.
pub const MAX_PATCH: usize = 128;
/// The most bytes of names in one packet.
const LABEL_BYTES: usize = 1000;
/// The delays that a destination can have, in milliseconds.
pub const DELAYS_MS: std::ops::RangeInclusive<u16> = 5..=500;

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
    /// It has not looked yet whether there is a key.
    pub is_starting: bool,
}

struct Pending {
    link: LinkId,
    request: u32,
    id: u64,
    what: Save,
}

/// Peak levels that fade after a while.
#[derive(Default)]
struct Peaks(Vec<(Level, f64)>);

impl Peaks {
    fn note(&mut self, levels: &[Level], now: f64) {
        self.0.resize(levels.len().min(MAX_LEVELS), (NO_LEVEL, now));
        for ((peak, since), &level) in self.0.iter_mut().zip(levels) {
            // A lower number is louder.
            if level <= *peak || now - *since > LEVEL_SECONDS {
                (*peak, *since) = (level, now);
            }
        }
    }

    fn levels(&self, now: f64) -> Vec<Level> {
        let fresh = |&(level, since): &(Level, f64)| {
            if now - since > 2.0 * LEVEL_SECONDS {
                NO_LEVEL
            } else {
                level
            }
        };
        self.0.iter().map(fresh).collect()
    }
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
    saves: u64,
    /// What people call the channels of the source.
    labels: Vec<String>,
    labels_revision: u32,
    source_peaks: Peaks,
    sink_peaks: Peaks,
    health: Health,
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
            saves: 0,
            labels: Vec::new(),
            labels_revision: 0,
            source_peaks: Peaks::default(),
            sink_peaks: Peaks::default(),
            health: Health::default(),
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

    /// What people call the channels of the source.
    pub fn set_labels(&mut self, labels: Vec<String>) {
        if labels != self.labels {
            self.labels = labels;
            self.labels_revision = self.labels_revision.wrapping_add(1);
        }
    }

    /// The latest peak levels of the source's and the destination's channels.
    pub fn note_levels(&mut self, source: &[Level], sink: &[Level], now: f64) {
        self.source_peaks.note(source, now);
        self.sink_peaks.note(sink, now);
    }

    /// How well audio arrives.
    pub fn set_health(&mut self, health: Health) {
        self.health = health;
    }

    fn save(&mut self, what: Save, out: &mut Vec<Action>) -> u64 {
        self.saves += 1;
        let id = self.saves;
        out.push(Action::Save { id, what });
        id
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
            sink.restore(connection.unwrap_or_default());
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
                    let what = Save::Address(sink.connection.clone());
                    self.save(what, out);
                }
            }
            Message::State { .. } | Message::Labels { .. } => {}
            Message::Lease { .. }
            | Message::Release { .. }
            | Message::GetState
            | Message::GetLabels { .. }
            | Message::Connect(_)
            | Message::Set(_) => {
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
            Message::Connect(connect) => {
                let change = self.check_connect(&connect).map(Save::Connection);
                self.change(link, request, change, now, out);
            }
            Message::Set(setting) => {
                let change = self.check_setting(setting);
                self.change(link, request, change, now, out);
            }
            Message::GetLabels { stream_id, first } => {
                let source = self.source.as_ref();
                let ours = source.is_some_and(|source| source.config.stream_id == stream_id);
                let mut labels = Vec::new();
                let mut room = LABEL_BYTES;
                for label in self.labels.iter().skip(first.into()).take_while(|_| ours) {
                    let Some(left) = room.checked_sub(1 + label.len()) else {
                        break;
                    };
                    room = left;
                    labels.push(label.clone());
                }
                let answer = Message::Labels {
                    request,
                    stream_id,
                    revision: self.labels_revision,
                    first,
                    labels,
                };
                self.reply(link, &answer, out);
            }
            _ => {}
        }
    }

    /// Saves a change before it takes effect, or answers right away if there is none.
    fn change(
        &mut self,
        link: LinkId,
        request: u32,
        change: Result<Save, Outcome>,
        now: f64,
        out: &mut Vec<Action>,
    ) {
        match change {
            Ok(what) if self.pending.is_none() => {
                let id = self.save(what.clone(), out);
                self.pending = Some(Pending {
                    link,
                    request,
                    id,
                    what,
                });
            }
            // Another change is being saved. The sender asks again.
            Ok(_) => {}
            Err(outcome) => self.reply_state(link, request, outcome, now, out),
        }
    }

    /// Returns what to save, or what to answer right away.
    fn check_setting(&self, setting: Setting) -> Result<Save, Outcome> {
        let unlocks = matches!(setting, Setting::Locked(_));
        // What is so already needs no change, which is fine on a locked computer too.
        let save = self.save_for(setting)?;
        if self.locked && !unlocks {
            return Err(Outcome::Locked);
        }
        Ok(save)
    }

    fn save_for(&self, setting: Setting) -> Result<Save, Outcome> {
        match setting {
            Setting::Name(name) if name.is_empty() || name.contains(['/', '#']) => {
                Err(Outcome::Unsupported)
            }
            Setting::Name(name) if name == self.name => Err(Outcome::Ok),
            Setting::Name(name) => Ok(Save::Name(name)),
            Setting::Locked(locked) if locked == self.locked => Err(Outcome::Ok),
            Setting::Locked(locked) => Ok(Save::Locked(locked)),
            Setting::Delay { sink_id, delay_ms } => match &self.sink {
                Some(sink) if sink.config.sink_id == sink_id => {
                    let least = sink.config.least_delay_ms;
                    if !self.health.adjustable || !DELAYS_MS.contains(&delay_ms) || delay_ms < least
                    {
                        Err(Outcome::Unsupported)
                    } else if self.health.delay_ms == delay_ms {
                        Err(Outcome::Ok)
                    } else {
                        Ok(Save::Delay(delay_ms))
                    }
                }
                _ => Err(Outcome::Unknown),
            },
            Setting::Labels {
                stream_id,
                first,
                labels: new,
            } => {
                let source = self.source.as_ref();
                if source.is_none_or(|source| source.config.stream_id != stream_id) {
                    return Err(Outcome::Unknown);
                }
                let (first, end) = (usize::from(first), usize::from(first) + new.len());
                if end > usize::from(osa_protocol::MAX_CHANNELS) {
                    return Err(Outcome::Unsupported);
                }
                let mut labels = self.labels.clone();
                labels.resize(labels.len().max(end), String::new());
                labels[first..end].clone_from_slice(&new);
                while labels.last().is_some_and(String::is_empty) {
                    labels.pop();
                }
                if labels == self.labels {
                    Err(Outcome::Ok)
                } else {
                    Ok(Save::Labels(labels))
                }
            }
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
        let patch = tidy_patch(&connect.patch, sink.config.channels);
        let too_high = |&channel: &u16| channel != SILENT && usize::from(channel) >= MAX_PATCH;
        if sink.config.sink_id != connect.sink_id {
            Err(Outcome::Unknown)
        } else if sink.config.manual {
            Err(Outcome::Manual)
        } else if connect.patch.len() > MAX_PATCH
            || connect.patch.iter().any(too_high)
            || self.is_own_stream(connect.source)
        {
            Err(Outcome::Unsupported)
        } else if wanted.map(|wanted| wanted.stream) == connect.source
            && sink.connection.patch == patch
            && !self.unreadable
        {
            Err(Outcome::Ok) // already so, perhaps because our answer was lost
        } else if self.locked {
            Err(Outcome::Locked)
        } else if sink.connection.revision != connect.expected_revision {
            Err(Outcome::Changed)
        } else {
            let same = wanted.filter(|wanted| Some(wanted.stream) == connect.source);
            let address = same.and_then(|wanted| wanted.address);
            let wanted = connect.source.map(|stream| Wanted {
                stream,
                name: connect.name.clone(),
                address,
            });
            Ok(Connection {
                revision: sink.connection.revision.wrapping_add(1),
                wanted,
                patch,
            })
        }
    }

    /// Something was written to disk, or not, and why.
    pub fn saved(&mut self, id: u64, outcome: Outcome, now: f64, out: &mut Vec<Action>) {
        let is_it = |pending: &mut Pending| pending.id == id;
        let Some(pending) = self.pending.take_if(is_it) else {
            return;
        };
        match pending.what {
            _ if outcome != Outcome::Ok => {}
            Save::Connection(connection) | Save::Address(connection) => {
                self.unreadable = false;
                self.with_sink(now, out, |sink, context| sink.connect(connection, context));
            }
            Save::Name(name) => {
                self.set_computer(name, self.locked);
                self.announce_soon(now);
            }
            Save::Locked(locked) => {
                self.locked = locked;
                self.announce_soon(now);
            }
            Save::Delay(delay_ms) => self.health.delay_ms = delay_ms,
            Save::Labels(labels) => self.set_labels(labels),
        }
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
        let program = Record::Program(Program {
            version: version(),
            locked: self.locked,
            labels_revision: self.labels_revision,
        });
        let mut records = vec![Record::Name(self.name.clone()), program];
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
            records.push(Record::Levels {
                of: LevelsOf::Stream(source.config.stream_id),
                levels: self.source_peaks.levels(now),
            });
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
            let sink_id = sink.config.sink_id;
            records.push(Record::Patch {
                sink_id,
                // Otherwise a patch would show up that nobody hears.
                patch: if sink.config.manual {
                    Vec::new()
                } else {
                    sink.connection.patch.clone()
                },
            });
            records.push(Record::Levels {
                of: LevelsOf::Sink(sink_id),
                levels: self.sink_peaks.levels(now),
            });
            records.push(Record::Health(Health {
                sink_id,
                ..self.health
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

    /// Which channels of the source the destination plays now.
    pub fn playing_patch(&self) -> &[u16] {
        self.sink.as_ref().map_or(&[], Sink::patch)
    }

    /// The same as it was chosen, which may be for a source that is still looked for.
    pub fn patch(&self) -> &[u16] {
        let sink = self.sink.as_ref().filter(|sink| !sink.config.manual);
        sink.map_or(&[], |sink| &sink.connection.patch)
    }

    pub fn health(&self) -> &Health {
        &self.health
    }

    /// How many channels the source has now, and whether it runs.
    pub fn source(&self) -> Option<(u16, u16, bool)> {
        let source = self.source.as_ref()?;
        let config = &source.config;
        Some((config.stream_id, config.channels, source.session_id != 0))
    }

    /// The latest peak levels of the source and the destination.
    pub fn levels(&self, now: f64) -> (Vec<Level>, Vec<Level>) {
        (self.source_peaks.levels(now), self.sink_peaks.levels(now))
    }

    pub fn labels(&self) -> &[String] {
        &self.labels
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
            is_starting: matches!(self.key, KeyState::Unknown),
        }
    }
}

/// Writes the same patch always in the same way, so that patches can be compared.
pub fn tidy_patch(patch: &[u16], channels: u16) -> Vec<u16> {
    let mut patch = patch.to_vec();
    let straight = |(channel, &source): (usize, &u16)| channel == usize::from(source);
    if patch.len() >= channels.into() {
        patch.truncate(channels.into());
        if patch.iter().enumerate().all(straight) {
            return Vec::new();
        }
    } else if !patch.is_empty() {
        patch.resize(channels.into(), SILENT);
    }
    patch
}

/// The version of these programs.
pub fn version() -> [u16; 3] {
    let mut parts = env!("CARGO_PKG_VERSION").split('.');
    [(); 3].map(|()| parts.next().and_then(|part| part.parse().ok()).unwrap_or(0))
}
