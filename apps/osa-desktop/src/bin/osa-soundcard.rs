//! The settings of the OSA Virtual Soundcard.

// Without this, Windows would open a console too.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use osa_desktop::shell::{self, Options};
use osa_desktop::soundcard::Soundcard;

fn main() -> ExitCode {
    osa_live::journal::open("soundcard");
    let options = Options {
        name: "soundcard",
        title: "OSA Virtual Soundcard",
        size: [520.0, 700.0],
        least: [460.0, 480.0],
        remembers: true,
    };
    shell::run(options, Soundcard::new)
}
