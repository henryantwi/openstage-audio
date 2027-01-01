//! Conversations between two programs, which prove that both have the system code,
//! are at the addresses they seem to be at, and are talking now.
//!
//! The asking side sends a Hello with a number nobody can guess. The answer, a
//! Welcome, repeats it and adds a number of its own. Every packet after that repeats
//! both, so a recording of an earlier conversation is worthless.

use std::net::SocketAddrV4;

use osa_protocol::{Envelope, Message};

use crate::code::{Key, hmac};
use crate::source::LEASE_SECONDS;

/// Time between rounds of Hellos, which then stays at the last one.
const ROUNDS: [f64; 2] = [0.25, 0.5];
/// Head start of the better address before the next one is tried.
const NEXT_ADDRESS: f64 = 0.1;
/// Cookies are good for this long at least, and twice as long at most.
const COOKIE_SECONDS: f64 = 30.0;
/// An ended conversation is remembered for longer than any of its cookies is good,
/// so that a recording of it cannot start it again.
const FORGET_AFTER: f64 = 90.0;
/// How many conversations to remember for each computer, and for all. Only those who
/// have the system code can use these up.
const MAX_LINKS_EACH: usize = 64;
const MAX_LINKS: usize = 512;

pub(crate) fn seal(key: &Key, envelope: &Envelope, message: &Message) -> Option<Vec<u8>> {
    message.encode(envelope, |content| key.sign(content))
}

/// Looking for a program at the addresses it may have.
pub(crate) struct Greeting {
    pub to_device: u64,
    nonce: u64,
    sent: usize,
    round: usize,
    next: f64,
    hurried: f64,
}

impl Greeting {
    pub fn new(to_device: u64, nonce: u64, now: f64) -> Self {
        Self {
            to_device,
            nonce,
            sent: 0,
            round: 0,
            next: now,
            hurried: now,
        }
    }

    /// Something new is known about the other side, so try again at once.
    pub fn hurry(&mut self, now: f64) {
        // Recordings of old announcements must not cause a flood.
        if now - self.hurried >= 0.5 {
            self.hurried = now;
            self.round = 0;
            self.next = self.next.min(now);
        }
    }

    /// Returns the next Hello, if it is time for one.
    pub fn poll(
        &mut self,
        now: f64,
        addresses: &[SocketAddrV4],
        key: &Key,
        me: u64,
    ) -> Option<(SocketAddrV4, Vec<u8>)> {
        if now < self.next || addresses.is_empty() {
            return None;
        }
        let address = addresses[self.sent % addresses.len()];
        self.sent += 1;
        if self.sent.is_multiple_of(addresses.len()) {
            self.next = now + ROUNDS[self.round.min(ROUNDS.len() - 1)];
            self.round += 1;
        } else {
            self.next = now + NEXT_ADDRESS;
        }
        let envelope = Envelope {
            from_device: me,
            to_device: self.to_device,
            key_tag: key.tag,
            counter: 0,
            from_nonce: self.nonce,
            to_nonce: 0,
            to_address: address,
        };
        Some((address, seal(key, &envelope, &Message::Hello)?))
    }

    /// Takes a Welcome. Returns the conversation if it answers this greeting.
    pub fn welcome(&self, envelope: &Envelope, from: SocketAddrV4, me: u64) -> Option<Call> {
        let matches = envelope.from_device == self.to_device && envelope.to_nonce == self.nonce;
        matches.then_some(Call {
            me,
            them: self.to_device,
            address: from,
            my_nonce: self.nonce,
            their_nonce: envelope.from_nonce,
            sent: 0,
            seen: envelope.counter,
        })
    }
}

/// The asking side of a conversation.
#[derive(Clone, Debug)]
pub(crate) struct Call {
    me: u64,
    pub them: u64,
    pub address: SocketAddrV4,
    my_nonce: u64,
    their_nonce: u64,
    sent: u32,
    seen: u32,
}

impl Call {
    /// Builds the next packet to send to `address`. Its counter is then `sent()`.
    pub fn packet(&mut self, key: &Key, message: &Message) -> Option<Vec<u8>> {
        self.sent += 1;
        let envelope = Envelope {
            from_device: self.me,
            to_device: self.them,
            key_tag: key.tag,
            counter: self.sent,
            from_nonce: self.my_nonce,
            to_nonce: self.their_nonce,
            to_address: self.address,
        };
        seal(key, &envelope, message)
    }

    pub fn sent(&self) -> u32 {
        self.sent
    }

    /// Whether a packet belongs to this conversation and is newer than the last.
    pub fn accept(&mut self, envelope: &Envelope, from: SocketAddrV4) -> bool {
        let fits = envelope.from_device == self.them
            && envelope.from_nonce == self.their_nonce
            && envelope.to_nonce == self.my_nonce
            && from == self.address
            && envelope.counter > self.seen;
        if fits {
            self.seen = envelope.counter;
        }
        fits
    }
}

/// Identifies a conversation on the answering side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinkId {
    pub device_id: u64,
    nonce: u64,
    cookie: u64,
}

struct Link {
    id: LinkId,
    address: SocketAddrV4,
    sent: u32,
    seen: u32,
    began: f64,
    heard: f64,
}

/// The answering side of all conversations.
///
/// It remembers nothing until the other side has proved that it gets its packets.
/// So forged or repeated Hellos cannot use anything up.
pub(crate) struct Answerer {
    secret: [u8; 32],
    links: Vec<Link>,
}

impl Answerer {
    pub fn new(mut random: impl FnMut() -> u64) -> Self {
        let mut secret = [0; 32];
        for part in secret.as_chunks_mut().0 {
            *part = random().to_be_bytes();
        }
        Self {
            secret,
            links: Vec::new(),
        }
    }

    /// Ends all conversations, such as when the system code changes.
    pub fn clear(&mut self) {
        self.links.clear();
    }

    fn cookie(&self, device_id: u64, nonce: u64, address: SocketAddrV4, period: u64) -> u64 {
        let mac = hmac(
            &self.secret,
            &[
                &period.to_be_bytes(),
                &device_id.to_be_bytes(),
                &nonce.to_be_bytes(),
                &address.ip().octets(),
                &address.port().to_be_bytes(),
            ],
        );
        u64::from_be_bytes([
            mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], mac[6], mac[7],
        ])
    }

    /// Answers a Hello. This is no longer than the Hello was.
    pub fn welcome(
        &self,
        hello: &Envelope,
        from: SocketAddrV4,
        now: f64,
        key: &Key,
    ) -> Option<Vec<u8>> {
        let period = (now / COOKIE_SECONDS) as u64;
        let envelope = Envelope {
            from_device: hello.to_device,
            to_device: hello.from_device,
            key_tag: key.tag,
            counter: 0,
            from_nonce: self.cookie(hello.from_device, hello.from_nonce, from, period),
            to_nonce: hello.from_nonce,
            to_address: from,
        };
        seal(key, &envelope, &Message::Welcome)
    }

    /// Returns the conversation that a packet belongs to, if it is genuine and new.
    pub fn accept(&mut self, envelope: &Envelope, from: SocketAddrV4, now: f64) -> Option<LinkId> {
        self.links.retain(|link| now - link.heard < FORGET_AFTER);
        let id = LinkId {
            device_id: envelope.from_device,
            nonce: envelope.from_nonce,
            cookie: envelope.to_nonce,
        };
        if let Some(link) = self.links.iter_mut().find(|link| link.id == id) {
            if link.address != from || envelope.counter <= link.seen {
                return None;
            }
            link.seen = envelope.counter;
            link.heard = now;
            return Some(id);
        }
        let period = (now / COOKIE_SECONDS) as u64;
        let genuine = [period, period.wrapping_sub(1)]
            .iter()
            .any(|&period| self.cookie(id.device_id, id.nonce, from, period) == id.cookie);
        if !genuine || envelope.counter == 0 {
            return None;
        }
        let theirs = |link: &Link| link.id.device_id == id.device_id;
        if self.links.iter().filter(|link| theirs(link)).count() >= MAX_LINKS_EACH {
            self.forget_one(theirs, now)?;
        } else if self.links.len() >= MAX_LINKS {
            self.forget_one(|_| true, now)?;
        }
        self.links.push(Link {
            id,
            address: from,
            sent: 0,
            seen: envelope.counter,
            began: now,
            heard: now,
        });
        Some(id)
    }

    /// Makes room for a conversation. None if all the others are in use, or so new that
    /// somebody could start them again with a recording.
    fn forget_one(&mut self, may_go: impl Fn(&Link) -> bool, now: f64) -> Option<()> {
        let links = self.links.iter().enumerate();
        let expired = |link: &Link| now - link.began > 2.0 * COOKIE_SECONDS;
        let quiet = |link: &Link| now - link.heard > LEASE_SECONDS;
        let quietest = links
            .filter(|(_, link)| may_go(link) && expired(link) && quiet(link))
            .min_by(|(_, a), (_, b)| a.heard.total_cmp(&b.heard))?
            .0;
        self.links.remove(quietest);
        Some(())
    }

    /// Builds the next packet of a conversation.
    pub fn packet(
        &mut self,
        id: LinkId,
        key: &Key,
        me: u64,
        message: &Message,
    ) -> Option<(SocketAddrV4, Vec<u8>)> {
        let link = self.links.iter_mut().find(|link| link.id == id)?;
        link.sent += 1;
        let envelope = Envelope {
            from_device: me,
            to_device: id.device_id,
            key_tag: key.tag,
            counter: link.sent,
            from_nonce: id.cookie,
            to_nonce: id.nonce,
            to_address: link.address,
        };
        Some((link.address, seal(key, &envelope, message)?))
    }
}
