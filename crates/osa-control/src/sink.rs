//! What a program wants to hear, and how it gets it.

use std::net::SocketAddrV4;

use osa_protocol::{Envelope, Grant, Message, Outcome, Patch, SinkStatus, StreamRef};

use crate::call::{Call, Greeting};
use crate::code::Key;
use crate::peers::{Adapter, Peers};
use crate::{Action, Gate, Random};

/// How often to ask for more time, give or take 10%.
const RENEW_EVERY: f64 = 2.0;
/// Without an answer for this long, start over. Audio keeps playing meanwhile.
const STALE_AFTER: f64 = 5.0;
/// Time until each repetition of an unanswered first request.
const ASKS: [f64; 7] = [0.1, 0.2, 0.4, 0.5, 0.5, 0.5, 0.5];
/// After a no, ask again after this long.
const REFUSED_PAUSE: f64 = 3.0;
/// Least time between requests because unknown audio arrives.
const URGENT_GAP: f64 = 0.2;
/// The first renewal comes this soon. An older one may have overtaken the request
/// on another path, and have sent the audio back there.
const SETTLE: f64 = 0.2;
/// Announcements can make it look again this often. Anyone can repeat old ones.
const SUSPECT_GAP: f64 = 3.0;
/// A better address has to be known for this long before it is tried.
const BETTER_FOR: f64 = 3.0;
/// Least time between attempts to get to a better address, and how long one takes.
const IMPROVE_EVERY: f64 = 30.0;
const IMPROVE_FOR: f64 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SinkConfig {
    pub sink_id: u16,
    pub channels: u16,
    /// The settings file decides what it plays.
    pub manual: bool,
    /// The shortest delay that it can have.
    pub least_delay_ms: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub stream: StreamRef,
    /// The computer's name when it was last known.
    pub name: String,
    /// Where it was last found.
    pub address: Option<SocketAddrV4>,
}

/// A destination's connection, as it is saved to disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Connection {
    /// Counts the changes that people made.
    pub revision: u32,
    pub wanted: Option<Wanted>,
    /// Which channels of the source to play.
    pub patch: Patch,
}

/// What a destination is doing, for people.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SinkView {
    pub status: SinkStatus,
    pub reason: Option<Outcome>,
    pub wanted: Option<Wanted>,
    /// Where the audio comes from.
    pub address: Option<SocketAddrV4>,
}

/// A connection that the source agreed to.
struct Active {
    call: Call,
    stream: StreamRef,
    session_id: u32,
    running: bool,
    run_id: u32,
    last_grant: f64,
    last_lease: f64,
    next_lease: f64,
    /// When to look for the source again, unless it answers before that.
    stale_at: f64,
}

impl Active {
    fn is_healthy(&self, now: f64) -> bool {
        now < self.stale_at && now - self.last_grant < STALE_AFTER
    }
}

enum Step {
    Greeting(Greeting),
    Asking { call: Call, asks: usize, next: f64 },
}

struct Attempt {
    stream: StreamRef,
    step: Step,
    /// If the audio plays already, and this only looks for a better way to get it:
    /// when to give up.
    improving_until: Option<f64>,
}

pub(crate) struct Sink {
    pub config: SinkConfig,
    pub connection: Connection,
    /// The patch for the audio that is let in now. While a new connection is on its way,
    /// the old audio keeps its own.
    playing_patch: Patch,
    active: Option<Active>,
    attempt: Option<Attempt>,
    refused: Option<(Outcome, f64)>,
    next_suspicion: f64,
    better_since: Option<f64>,
    next_improvement: f64,
}

/// What a sink needs from the rest of the program.
pub(crate) struct Context<'a> {
    pub now: f64,
    pub me: u64,
    pub run_id: u32,
    pub key: &'a Key,
    pub peers: &'a Peers,
    pub adapters: &'a [Adapter],
    pub random: &'a mut Random,
    pub out: &'a mut Vec<Action>,
}

impl Context<'_> {
    fn send(&mut self, call: &mut Call, message: &Message) {
        if let Some(packet) = call.packet(self.key, message) {
            let to = call.address;
            self.out.push(Action::Send { to, packet });
        }
    }

    fn jitter(&mut self, seconds: f64) -> f64 {
        seconds * (0.9 + 0.2 * ((self.random)() % 1000) as f64 / 1000.0)
    }
}

impl Sink {
    pub fn new(config: SinkConfig) -> Self {
        Self {
            config,
            connection: Connection::default(),
            playing_patch: Patch::default(),
            active: None,
            attempt: None,
            refused: None,
            next_suspicion: f64::NEG_INFINITY,
            better_since: None,
            next_improvement: f64::NEG_INFINITY,
        }
    }

    /// Takes what was saved to disk.
    pub fn restore(&mut self, connection: Connection) {
        self.connection = connection;
        self.use_patch();
    }

    /// Which channels of the source to play now. Audio from a fixed address is not
    /// patched, since nobody could change that.
    pub fn patch(&self) -> &[u16] {
        if self.config.manual {
            &[]
        } else {
            &self.playing_patch
        }
    }

    fn use_patch(&mut self) {
        self.playing_patch.clone_from(&self.connection.patch);
    }

    fn wanted(&self) -> Option<StreamRef> {
        self.connection.wanted.as_ref().map(|wanted| wanted.stream)
    }

    fn lease(&self, stream: StreamRef, run_id: u32) -> Message {
        Message::Lease {
            stream_id: stream.stream_id,
            sink_id: self.config.sink_id,
            run_id,
        }
    }

    /// Tells the source to stop, if that gets through. Otherwise the lease ends.
    pub fn hang_up(&mut self, context: &mut Context<'_>) {
        if let Some(mut active) = self.active.take() {
            let release = Message::Release {
                stream_id: active.stream.stream_id,
                sink_id: self.config.sink_id,
            };
            context.send(&mut active.call, &release);
        }
        self.attempt = None;
    }

    /// Drops everything without telling anyone, because the key is gone.
    pub fn drop_connection(&mut self) {
        (self.active, self.attempt, self.refused) = (None, None, None);
    }

    /// Changes what to play. What plays now goes on until the new audio is there.
    pub fn connect(&mut self, connection: Connection, context: &mut Context<'_>) {
        self.connection = connection;
        self.refused = None;
        self.attempt = None;
        let Some(wanted) = self.wanted() else {
            self.hang_up(context);
            context.out.push(Action::Gate(Gate::Closed));
            return;
        };
        let other = |active: &Active| active.stream != wanted;
        if !self.active.as_ref().is_some_and(other) {
            self.use_patch();
        }
    }

    /// This computer's addresses changed, so the source cannot answer any more.
    pub fn moved(&mut self) {
        if let Some(active) = &mut self.active {
            active.stale_at = f64::NEG_INFINITY;
        }
        self.attempt = None;
    }

    /// The source may be gone or somewhere else, so look for it. Whatever still
    /// arrives goes on playing.
    fn suspect(&mut self, now: f64) {
        if let Some(active) = &mut self.active {
            let soon = now.max(self.next_suspicion);
            active.stale_at = active.stale_at.min(soon);
        }
    }

    fn is_connected_to(&self, device_id: u64, port: u16) -> bool {
        self.active.as_ref().is_some_and(|active| {
            (active.stream.device_id, active.call.address.port()) == (device_id, port)
        })
    }

    /// A program was restarted, or has an address that was not known before.
    pub fn heard_news(&mut self, device_id: u64, port: u16, now: f64) {
        if self.is_connected_to(device_id, port) {
            self.suspect(now);
        }
        if let Some(Attempt { stream, step, .. }) = &mut self.attempt
            && stream.device_id == device_id
            && let Step::Greeting(greeting) = step
        {
            greeting.hurry(now);
        }
    }

    /// A program said goodbye. It may come back at another address.
    pub fn heard_goodbye(&mut self, device_id: u64, port: u16, run_id: u32, now: f64) {
        // Anyone can repeat the goodbye of an earlier run.
        let is_this_run = |active: &Active| active.run_id == run_id;
        if self.is_connected_to(device_id, port) && self.active.as_ref().is_some_and(is_this_run) {
            self.suspect(now);
        }
    }

    /// Audio arrives from the right place, but from an unknown session.
    pub fn unknown_session(&mut self, now: f64) {
        if let Some(active) = &mut self.active
            && now - active.last_lease >= URGENT_GAP
        {
            active.next_lease = active.next_lease.min(now);
        }
    }

    pub fn poll(&mut self, context: &mut Context<'_>) {
        let now = context.now;
        if self.config.manual {
            return;
        }
        let message = |stream| self.lease(stream, context.run_id);
        let renewal = self.active.as_ref().map(|active| message(active.stream));
        if let (Some(active), Some(renewal)) = (&mut self.active, renewal)
            && now >= active.next_lease
        {
            context.send(&mut active.call, &renewal);
            active.last_lease = now;
            active.next_lease = now + context.jitter(RENEW_EVERY);
        }

        let Some(wanted) = self.wanted() else {
            self.attempt = None;
            return;
        };
        if self.refused.is_some_and(|(_, until)| now < until) {
            self.attempt = None;
            return;
        }
        let mut addresses = context.peers.addresses_of(wanted, context.adapters);
        let healthy = self.active.as_ref();
        let healthy = healthy.filter(|active| active.stream == wanted && active.is_healthy(now));
        let improving_until = match healthy.map(|active| *active.call.address.ip()) {
            // The audio plays, so only look at addresses on a better path.
            Some(current) => {
                let rank = |ip| Adapter::rank(context.adapters, ip);
                addresses.retain(|address| rank(*address.ip()) < rank(current));
                let Some(until) = self.improve(!addresses.is_empty(), now) else {
                    self.attempt = None;
                    return;
                };
                Some(until)
            }
            None => {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|active| now >= active.stale_at)
                {
                    self.next_suspicion = now + SUSPECT_GAP;
                }
                let saved = self.connection.wanted.as_ref().and_then(|w| w.address);
                addresses.extend(saved.filter(|saved| !addresses.contains(saved)));
                None
            }
        };
        let fits = |attempt: &Attempt| {
            attempt.stream == wanted
                && attempt.improving_until.is_some() == improving_until.is_some()
        };
        if !self.attempt.as_ref().is_some_and(fits) {
            let nonce = (context.random)();
            self.attempt = Some(Attempt {
                stream: wanted,
                step: Step::Greeting(Greeting::new(wanted.device_id, nonce, now)),
                improving_until,
            });
        }
        let lease = self.lease(wanted, context.run_id);
        let Some(Attempt { step, .. }) = &mut self.attempt else {
            return;
        };
        match step {
            Step::Greeting(greeting) => {
                let hello = greeting.poll(now, &addresses, context.key, context.me);
                if let Some((to, packet)) = hello {
                    context.out.push(Action::Send { to, packet });
                }
            }
            Step::Asking { call, asks, next } if now >= *next => match ASKS.get(*asks) {
                Some(wait) => {
                    context.send(call, &lease);
                    *asks += 1;
                    *next = now + wait;
                }
                None => self.attempt = None, // start over
            },
            Step::Asking { .. } => {}
        }
    }

    /// Whether to look for a better way to get audio that plays already. Returns
    /// when to give up.
    fn improve(&mut self, better_is_known: bool, now: f64) -> Option<f64> {
        if !better_is_known {
            self.better_since = None;
            return None;
        }
        let attempt = self.attempt.as_ref();
        if let Some(until) = attempt.and_then(|attempt| attempt.improving_until) {
            return (now < until).then_some(until);
        }
        let since = *self.better_since.get_or_insert(now);
        if now - since < BETTER_FOR || now < self.next_improvement {
            return None;
        }
        self.next_improvement = now + IMPROVE_EVERY;
        Some(now + IMPROVE_FOR)
    }

    /// Takes a Welcome. Returns whether it was for this sink.
    pub fn welcome(
        &mut self,
        envelope: &Envelope,
        from: SocketAddrV4,
        context: &mut Context<'_>,
    ) -> bool {
        let Some(attempt) = &mut self.attempt else {
            return false;
        };
        let Step::Greeting(greeting) = &attempt.step else {
            return false;
        };
        let Some(call) = greeting.welcome(envelope, from, context.me) else {
            return false;
        };
        attempt.step = Step::Asking {
            call,
            asks: 0,
            next: context.now,
        };
        self.poll(context);
        true
    }

    /// Takes a Grant. Returns whether the connection should be saved again, because
    /// the source was found at another address.
    pub fn grant(
        &mut self,
        envelope: &Envelope,
        from: SocketAddrV4,
        grant: &Grant,
        context: &mut Context<'_>,
    ) -> bool {
        let now = context.now;
        if grant.sink_id != self.config.sink_id {
            return false;
        }
        if let Some(active) = &mut self.active
            && active.stream.stream_id == grant.stream_id
            && active.call.accept(envelope, from)
        {
            if grant.outcome != Outcome::Ok {
                // The lease had run out, and the source cannot start a new one.
                self.active = None;
                self.refused = Some((grant.outcome, now + REFUSED_PAUSE));
                return false;
            }
            active.last_grant = now;
            active.stale_at = f64::INFINITY;
            self.refused = None;
            self.update(grant, context);
            return false;
        }
        let Some(Attempt {
            stream,
            step: Step::Asking { call, .. },
            ..
        }) = &mut self.attempt
        else {
            return false;
        };
        if stream.stream_id != grant.stream_id || !call.accept(envelope, from) {
            return false;
        }
        let (stream, call) = (*stream, call.clone());
        self.attempt = None;
        if grant.outcome != Outcome::Ok {
            self.refused = Some((grant.outcome, now + REFUSED_PAUSE));
            return false;
        }
        self.refused = None;
        if self.active.as_ref().is_some_and(|old| old.stream != stream) {
            self.hang_up(context);
        }
        self.active = Some(Active {
            call,
            stream,
            session_id: 0,
            running: false,
            run_id: grant.run_id,
            last_grant: now,
            last_lease: now,
            next_lease: now + SETTLE,
            stale_at: f64::INFINITY,
        });
        self.update(grant, context);
        let wanted = self.connection.wanted.as_mut();
        wanted.is_some_and(|wanted| wanted.address.replace(from) != Some(from))
    }

    /// Opens the gate for the audio that a Grant describes.
    fn update(&mut self, grant: &Grant, context: &mut Context<'_>) {
        let wanted = self.wanted();
        let Some(active) = &mut self.active else {
            return;
        };
        active.running = grant.running;
        active.run_id = grant.run_id;
        // Without a session, let the end of the old one through.
        if grant.session_id != 0 && active.session_id != grant.session_id {
            active.session_id = grant.session_id;
            context.out.push(Action::Gate(Gate::Only {
                address: active.call.address,
                stream: active.stream,
                session_id: grant.session_id,
            }));
            if Some(active.stream) == wanted {
                self.use_patch();
            }
        }
    }

    /// The address of the source that it is connected to.
    pub fn other_end(&self) -> Option<SocketAddrV4> {
        Some(self.active.as_ref()?.call.address)
    }

    pub fn view(&self, now: f64, audio_arrives: bool) -> SinkView {
        let (mut status, mut reason) = (SinkStatus::Looking, None);
        let wanted = self.wanted();
        let active = self.active.as_ref();
        if self.config.manual {
            status = SinkStatus::Manual;
        } else if wanted.is_none() {
            status = SinkStatus::Idle;
        } else if let Some(active) = active.filter(|active| Some(active.stream) == wanted)
            && (audio_arrives || now - active.last_grant < STALE_AFTER)
        {
            status = match (audio_arrives, active.running) {
                (true, _) => SinkStatus::Playing,
                (false, true) => SinkStatus::NoAudio,
                (false, false) => SinkStatus::NoDevice,
            };
        } else if let Some((outcome, _)) = self.refused {
            (status, reason) = (SinkStatus::Refused, Some(outcome));
        }
        SinkView {
            status,
            reason,
            wanted: self.connection.wanted.clone(),
            address: active.map(|active| active.call.address),
        }
    }
}
