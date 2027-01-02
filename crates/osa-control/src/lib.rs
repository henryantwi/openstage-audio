//! Decides how OSA programs find each other, connect, and connect again.
//!
//! Nothing here touches a socket, a file or a clock. Packets and the time go in, and
//! `Action`s come out, so that hours of trouble can be simulated in seconds.
//!
//! The receiving program owns each connection. It saves what it wants to hear, and
//! keeps asking the source for it. The source sends audio only to those who asked
//! lately, so nothing has to be cleaned up after a crash.

mod call;
mod code;
mod controller;
mod node;
mod peers;
mod sink;
mod source;
mod words;

pub use code::{CodeError, Key, SystemCode};
pub use controller::{Controller, Found, Order, Stranger};
pub use node::{DELAYS_MS, MAX_PATCH, Node, NodeConfig, NodeStatus, tidy_patch, version};
pub use peers::Adapter;
pub use sink::{Connection, SinkConfig, SinkView, Wanted};
pub use source::{MAX_LISTENERS, SourceConfig, Target};
pub use words::{
    explain_outcome, explain_sink, level_in_db, level_of, place, sink_name, stream_name,
};

use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};

use osa_protocol::StreamRef;

/// Gives numbers that nobody can guess.
pub type Random = Box<dyn FnMut() -> u64 + Send>;

/// Something for the caller to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Send this from the program's own port.
    Send { to: SocketAddrV4, packet: Vec<u8> },
    /// Send this from the shared discovery port to the same port of this address.
    Broadcast { to: Ipv4Addr, packet: Vec<u8> },
    /// Accept only this audio from now on.
    Gate(Gate),
    /// Send audio to exactly these receivers from now on.
    Targets(Vec<Target>),
    /// Write this to disk, and then call `Node::saved` with the same number and how it
    /// went.
    Save { id: u64, what: Save },
}

/// Something that outlives the program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Save {
    Connection(Connection),
    /// The same connection as before, whose source was found at another address. Nobody
    /// decided that, so it is written even if this computer is locked.
    Address(Connection),
    /// What people call this computer.
    Name(String),
    /// Whether anything of this computer may be changed.
    Locked(bool),
    /// How long the destination holds audio, in milliseconds.
    Delay(u16),
    /// What people call the channels of the stream.
    Labels(Vec<String>),
}

/// Which audio to accept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Gate {
    #[default]
    Closed,
    /// Any stream, one at a time. Only for computers that were never set up.
    Anyone,
    /// Any stream from this computer.
    From(IpAddr),
    Only {
        address: SocketAddrV4,
        stream: StreamRef,
        session_id: u32,
    },
}

/// What this computer knows about its system code.
#[derive(Clone, Debug, Default)]
pub enum KeyState {
    /// Not looked up yet.
    #[default]
    Unknown,
    /// This computer was never set up.
    Missing,
    /// There is one, but it cannot be read. This must never count as missing.
    Unreadable,
    Ready(Key),
}

impl KeyState {
    pub fn key(&self) -> Option<&Key> {
        match self {
            Self::Ready(key) => Some(key),
            _ => None,
        }
    }
}
