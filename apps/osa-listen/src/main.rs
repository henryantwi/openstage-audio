//! Plays a DAW's mix on the computer that streams it.
//!
//! It has a window because OBS can only capture the sound of programs that have one.

// Without this, Windows would open a console too.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod output;
mod resample;
mod session;
#[cfg(windows)]
mod window;

use std::error::Error;
use std::net::IpAddr;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use osa_transport::{MIX_PORT, stay_awake};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The rate of the OpenStage Audio driver. Windows converts it if the sound card
/// runs at another one.
const SAMPLE_RATE: u32 = 48_000;
const TITLE: &str = "OpenStage Audio - Mix";

const USAGE: &str = "\
Plays the mix that the OpenStage Audio driver sends from another computer.
To choose the computer, run \"osa connect\" on this one or any other.
In OBS, add an \"Application Audio Capture\" source and choose this program.

Usage: osa-listen [options]

  --device <name>   Where to play, by any part of its name
                    (default: the system's default output)
  --delay <ms>      How long to hold audio before playing it, 20 to 500.
                    Raise it if there are gaps. Without this, it is 200 until
                    somebody changes it in OSA Controller
  --from <address>  Only play audio from this address, and ignore \"osa connect\".
                    For networks where the computers cannot find each other
  --port <n>        UDP port to listen on (default: 47801)
  --seconds <n>     Stop after this long (default: until the window is closed)
  --check-options   Only check that these options make sense, and then stop
  --list-devices    Only print the devices that can play, as JSON";

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    device: Option<String>,
    /// Instead of the saved one, which can also be changed from elsewhere.
    delay: Option<Duration>,
    from: Option<IpAddr>,
    port: u16,
    seconds: Option<f64>,
    only_check: bool,
    only_list: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            device: None,
            delay: None,
            from: None,
            port: MIX_PORT,
            seconds: None,
            only_check: false,
            only_list: false,
        }
    }
}

/// What the window and the audio have to tell each other.
#[derive(Default)]
pub struct Shared {
    quit: AtomicBool,
    text: Mutex<String>,
}

impl Shared {
    fn show(&self, text: String) {
        *self.text.lock().unwrap_or_else(PoisonError::into_inner) = text;
    }

    fn text(&self) -> String {
        let text = self.text.lock().unwrap_or_else(PoisonError::into_inner);
        text.clone()
    }
}

fn parse_options(mut args: impl Iterator<Item = String>) -> Result<Option<Options>> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--device" => options.device = Some(value()?),
            "--delay" => {
                let delay = value()?.parse().ok().filter(|ms| (20..=500).contains(ms));
                let delay = delay.ok_or("--delay must be from 20 to 500")?;
                options.delay = Some(Duration::from_millis(delay));
            }
            "--from" => options.from = Some(value()?.parse()?),
            "--port" => options.port = value()?.parse()?,
            "--seconds" => {
                let seconds = value()?.parse().ok().filter(|&s: &f64| s > 0.0);
                options.seconds = Some(seconds.ok_or("--seconds must be above zero")?);
            }
            "--check-options" => options.only_check = true,
            "--list-devices" => options.only_list = true,
            _ => return Err(format!("unknown option {arg}\n\n{USAGE}").into()),
        }
    }
    Ok(Some(options))
}

fn main() -> ExitCode {
    let arguments = || std::env::args().skip(1);
    let options = match parse_options(arguments()) {
        Ok(Some(options)) if options.only_check => return ExitCode::SUCCESS,
        Ok(Some(options)) if options.only_list => {
            println!("{}", session::outputs());
            return ExitCode::SUCCESS;
        }
        Ok(Some(options)) => options,
        Ok(None) => {
            tell(USAGE);
            return ExitCode::SUCCESS;
        }
        // Another program reads this, which cannot click on a message.
        Err(err) if arguments().any(|argument| argument == "--check-options") => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
        Err(err) => {
            tell(&err.to_string());
            return ExitCode::FAILURE;
        }
    };
    stay_awake();
    let shared = Arc::new(Shared::default());
    let playing = {
        let shared = Arc::clone(&shared);
        std::thread::spawn(move || {
            let started = Instant::now();
            let ended = || {
                let enough = |limit| started.elapsed().as_secs_f64() > limit;
                let asked = shared.quit.load(Relaxed) || osa_live::stop_requested();
                asked || options.seconds.is_some_and(enough)
            };
            session::play(&options, &shared, &ended);
            shared.quit.store(true, Relaxed);
        })
    };
    wait(&shared);
    shared.quit.store(true, Relaxed);
    match playing.join() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Shows the window until it is closed or the audio ends.
#[cfg(windows)]
fn wait(shared: &Arc<Shared>) {
    window::run(TITLE, shared);
}

#[cfg(windows)]
fn tell(text: &str) {
    window::tell(TITLE, text);
}

#[cfg(not(windows))]
fn wait(shared: &Arc<Shared>) {
    println!("{TITLE}");
    let mut before = String::new();
    while !shared.quit.load(Relaxed) {
        let text = shared.text();
        if text != before {
            println!("\n{text}");
        }
        before = text;
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(not(windows))]
fn tell(text: &str) {
    println!("{text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Options>> {
        parse_options(args.iter().map(ToString::to_string))
    }

    #[test]
    fn options_are_read() {
        assert_eq!(parse(&[]).unwrap(), Some(Options::default()));
        assert_eq!(parse(&["--port", "5", "--help"]).unwrap(), None);
        let args = ["--device", "usb", "--delay", "50", "--from", "10.0.0.1"];
        let options = parse(&args).unwrap().unwrap();
        assert_eq!(options.device.as_deref(), Some("usb"));
        assert_eq!(options.delay, Some(Duration::from_millis(50)));
        assert_eq!(options.from, "10.0.0.1".parse().ok());
    }

    #[test]
    fn bad_options_are_rejected() {
        for args in [
            &["--delay", "10"][..],
            &["--delay", "501"],
            &["--delay"],
            &["--port", "70000"],
            &["--seconds", "nan"],
            &["--from", "studio"],
            &["10.0.0.1"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
