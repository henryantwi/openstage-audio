//! Gets going again when an audio driver hangs.
//!
//! Some drivers never return when they are told to close a device that was unplugged.
//! Nothing inside this program can end that, so it starts itself again and ends.

use std::process::Command;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Tells the new program that the old one may still have its port.
const RESTARTED: &str = "OSA_RESTARTED";
const CLOSING_TIMEOUT: Duration = Duration::from_secs(5);
const PORT_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs `work`. If that hangs, this program ends, and starts again if `again` is set.
pub fn unless_done(again: bool, work: impl FnOnce()) {
    let (done, waiting) = channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if waiting.recv_timeout(CLOSING_TIMEOUT) != Err(RecvTimeoutError::Timeout) {
            return;
        }
        eprintln!("The audio driver hangs.");
        if again {
            eprintln!("Starting again.");
            let program = std::env::current_exe();
            let arguments = std::env::args_os().skip(1);
            let started = program.and_then(|program| {
                let mut command = Command::new(program);
                command.args(arguments).env(RESTARTED, "1").spawn()
            });
            if let Err(err) = started {
                eprintln!("That did not work: {err}");
            }
        }
        end();
    });
    work();
    drop(done);
    let _ = watchdog.join();
}

/// Ends at once, without asking the driver's DLL to clean up, as that may hang too.
#[cfg(windows)]
fn end() -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: plain system calls. Everything this program has is freed by the system.
    unsafe { TerminateProcess(GetCurrentProcess(), 1) };
    std::process::abort()
}

#[cfg(not(windows))]
fn end() -> ! {
    std::process::abort()
}

/// Opens a port. After a restart, this waits for the old program to end.
pub fn wait_for_port<T>(open: impl Fn() -> Result<T, String>) -> Result<T, String> {
    let started = Instant::now();
    loop {
        let result = open();
        let wait = std::env::var_os(RESTARTED).is_some() && started.elapsed() < PORT_TIMEOUT;
        if result.is_ok() || !wait {
            return result;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
