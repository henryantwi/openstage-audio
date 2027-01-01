//! Gets going again when an audio driver hangs.
//!
//! Some drivers never return when they are told to close a device that was unplugged,
//! or to open one that is not there. Nothing inside this program can end that, so it
//! starts itself again and ends.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use crate::screen::{self, warn};

/// Tells the new program that the old one may still have its port.
const RESTARTED: &str = "OSA_RESTARTED";

/// Whether this program was started by itself.
pub fn is_again() -> bool {
    std::env::var_os(RESTARTED).is_some()
}

/// Runs `work`. If that takes longer than `limit`, this program ends, and starts again
/// if `again` says so then.
pub fn unless_stuck<T>(
    limit: Duration,
    again: &(dyn Fn() -> bool + Sync),
    work: impl FnOnce() -> T,
) -> T {
    let (done, waiting) = channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            if waiting.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
                start_over(again());
            }
        });
        // Also ends the thread above if this panics.
        let _done = done;
        work()
    })
}

fn start_over(again: bool) -> ! {
    warn("The audio driver hangs.");
    if again {
        warn("Starting again.");
        let program = std::env::current_exe();
        let arguments = std::env::args_os().skip(1);
        let started = program.and_then(|program| {
            let mut command = Command::new(program);
            command.args(arguments).env(RESTARTED, "1").spawn()
        });
        if let Err(err) = started {
            warn(format!("That did not work: {err}"));
        }
    }
    screen::finish();
    end()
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

/// Opens a port. After a restart, this waits for the old program to end. That can take
/// long if its driver is stuck inside Windows.
pub fn wait_for_port<T>(
    quit: &AtomicBool,
    open: impl Fn() -> Result<T, String>,
) -> Result<T, String> {
    let mut tries = 0;
    loop {
        let result = open();
        let Err(problem) = &result else {
            return result;
        };
        if !is_again() || quit.load(Relaxed) {
            return result;
        }
        tries += 1;
        if tries == 30 {
            warn(format!(
                "{problem}\nThat may be this program itself, from before. Waiting for it to end."
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    const LIMIT: Duration = Duration::from_secs(1);

    /// Where the program under test, which is this one, says that it was started again.
    const REPORT: &str = "OSA_TEST_HANG";

    #[test]
    fn a_driver_that_hangs_does_not_end_the_show() {
        let name = "restart::tests::a_driver_that_hangs_does_not_end_the_show";
        if let Some(report) = std::env::var_os(REPORT) {
            if is_again() {
                std::fs::write(report, std::process::id().to_string()).unwrap();
                return;
            }
            unless_stuck(LIMIT, &|| true, || {
                std::thread::sleep(Duration::from_secs(3600));
            });
        }
        // Nothing happens if it does not hang.
        assert_eq!(unless_stuck(LIMIT, &|| true, || 5), 5);

        let report: PathBuf = std::env::temp_dir().join(format!("osa-hang-{}", std::process::id()));
        let started = Instant::now();
        let mut program = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(REPORT, &report)
            .spawn()
            .unwrap();
        let first = program.id();
        assert!(!program.wait().unwrap().success());
        assert!(started.elapsed() < LIMIT + Duration::from_secs(5));
        while !report.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "it did not start again"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(100));
        let second: u32 = std::fs::read_to_string(&report).unwrap().parse().unwrap();
        assert_ne!(first, second);
        std::fs::remove_file(report).unwrap();
    }
}
