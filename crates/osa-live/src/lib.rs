//! Sends and receives live audio, with the sockets and threads that takes.
//!
//! Real-time callbacks only touch lock-free queues here. The network has threads of
//! its own, so it can never hold up an audio device.

mod ids;
mod paced;
mod queue;
mod receive;
mod send;

pub use ids::{device_id, local_address, random_id};
pub use osa_recorder::Stats;
pub use paced::Paced;
pub use queue::{Piece, QueueReader, QueueWriter, queue};
pub use receive::{Feed, ReceiveConfig, ReceiveStats, Receiver};
pub use send::{Job, SendStats, Source, Totals, open_socket, send};

/// A peak level in dB below full scale, for people to read.
pub fn decibels(peak: f32) -> String {
    if peak > 0.0 {
        format!("{:.0}", 20.0 * peak.log10())
    } else {
        "-inf".to_owned()
    }
}
