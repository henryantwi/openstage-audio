//! Shows and changes a whole OpenStage Audio system.
//!
//! The Controller's window and the command line are two ways to use this. So everything
//! that the window can do can also be done, and checked, by a script.

pub mod autostart;
mod director;
pub mod firewall;
pub mod map;
pub mod programs;
pub mod remote;
mod setup;
mod view;

pub use director::{Change, Director, Done, check_name};
pub use setup::{Plan, SavedConnection, SavedNames, Setup};
pub use view::{
    Computer, Destination, Id, Level, Source, Stranger, View, Warning, number_of, parse_patch,
};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;
