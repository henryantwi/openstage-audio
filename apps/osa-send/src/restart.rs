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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Where the program under test, which is this one, says that it was started again.
    const REPORT: &str = "OSA_TEST_HANG";

    #[test]
    fn a_driver_that_hangs_does_not_end_the_show() {
        let name = "restart::tests::a_driver_that_hangs_does_not_end_the_show";
        if let Some(report) = std::env::var_os(REPORT) {
            if std::env::var_os(RESTARTED).is_some() {
                std::fs::write(report, std::process::id().to_string()).unwrap();
                return;
            }
            unless_done(true, || std::thread::sleep(Duration::from_secs(3600)));
        }
        // Nothing happens if it does not hang.
        unless_done(true, || {});

        let report: PathBuf = std::env::temp_dir().join(format!("osa-hang-{}", std::process::id()));
        let started = Instant::now();
        let mut program = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(REPORT, &report)
            .spawn()
            .unwrap();
        let first = program.id();
        assert!(!program.wait().unwrap().success());
        assert!(started.elapsed() < CLOSING_TIMEOUT + Duration::from_secs(5));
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
