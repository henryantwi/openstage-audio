//! Sends and receives live audio, with the sockets and threads that takes.
//!
//! Real-time callbacks only touch lock-free queues here. The network has threads of
//! its own, so it can never hold up an audio device.

mod adapters;
mod desk;
mod ids;
pub mod journal;
mod network;
mod outbox;
mod paced;
mod port;
mod queue;
pub mod report;
mod secret;
mod send;
pub mod settings;
mod stop;
mod store;

pub use adapters::{adapters, discovery_port};
pub use desk::Desk;
pub use ids::{device_id, local_address, random_id, session_id};
pub use network::{Network, NetworkConfig, SinkSetup, Watcher};
pub use osa_recorder::Stats;
pub use paced::Paced;
pub use port::{Feed, ListenConfig, Port, ReceiveStats};
pub use queue::{Piece, QueueReader, QueueWriter, queue};
pub use send::{Job, SendStats, Source, Targets, Totals, send};
pub use stop::{forget_stop, stop_path, stop_requested};
pub use store::{
    Computer, folder, load_code, load_connection, load_labels, new_code, save_code,
    save_connection, save_labels, write as write_file,
};

/// A peak level in dB below full scale, for people to read.
pub fn decibels(peak: f32) -> String {
    if peak > 0.0 {
        format!("{:.0}", 20.0 * peak.log10())
    } else {
        "-inf".to_owned()
    }
}
