//! Splits audio into OSA packets and puts it back together.
//!
//! This crate does no networking itself, so every kind of packet loss can be
//! tested without a network.

mod assembler;
mod controls;
mod packetizer;
mod player;
mod priority;
mod receiver;
mod requester;
mod resender;
mod sender;

pub use assembler::{Assembler, Audio};
pub use controls::{Controls, Levels};
pub use packetizer::{Packetizer, StreamConfig};
pub use player::{Player, PlayerStats};
pub use priority::{prioritise_thread, stay_awake};
pub use receiver::{Outcome, Report, StreamReceiver};
pub use requester::{Requester, RequesterStats};
pub use resender::{ResendQueue, Resender};
pub use sender::StreamSender;

/// The UDP port OSA uses unless told otherwise.
pub const DEFAULT_PORT: u16 = 47_800;
/// The UDP port for a DAW's mix. It differs, so that one computer can receive both.
pub const MIX_PORT: u16 = 47_801;
/// The UDP port of a program that sends from a captured device.
pub const SEND_PORT: u16 = 47_802;
/// The UDP port on which all OSA programs announce themselves.
pub const DISCOVERY_PORT: u16 = 47_803;
