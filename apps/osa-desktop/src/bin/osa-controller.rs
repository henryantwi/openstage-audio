//! OSA Controller: shows and changes a whole OpenStage Audio system.
//!
//! It is only a remote control. The audio goes on when this is closed.

// Without this, Windows would open a console too.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use osa_desk::programs::{LAUNCH, launch};
use osa_desktop::controller::Controller;
use osa_desktop::shell::{self, Options};

fn main() -> ExitCode {
    osa_live::journal::open("controller");
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let [what, program, options @ ..] = arguments.as_slice()
        && what == LAUNCH
    {
        // Windows runs this at login, and nobody would read a message.
        return match launch(program, options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let level = osa_live::journal::Severity::Error;
                let text = format!("{program} could not be started with Windows: {err}");
                osa_live::journal::write(level, "not-started", text, ().into());
                ExitCode::FAILURE
            }
        };
    }
    let options = Options {
        name: "controller",
        title: "OSA Controller",
        size: [1280.0, 800.0],
        least: [900.0, 560.0],
        remembers: true,
    };
    shell::run(options, Controller::new)
}
