//! Gets going again when an audio driver hangs or crashes.
//!
//! Some drivers never return when they are told to close a device that was unplugged,
//! or to open one that is not there. Nothing inside a program can end that. So the
//! work is done by a second copy of this program, the worker. The first one only
//! watches it, and starts another if it ends like that.

use std::process::{Child, Command, ExitCode, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crate::PROGRAM;
use crate::screen::{self, warn};

/// Makes a program the worker. This says for how many seconds there have been workers.
const WORKER: &str = "OSA_WORKER";
/// How a worker ends that wants to be replaced. Nothing else uses this number.
pub const AGAIN: u32 = 0x4F53_4101;
/// How a program ends that was stopped with Ctrl+C before it could prepare for that.
const INTERRUPTED: u32 = 0xC000_013A;
/// Rust ends programs like this when there is a mistake in them.
const PANICKED: u32 = 101;
/// A pause before replacing a worker that crashed, which may happen again at once.
const PAUSE: Duration = Duration::from_secs(2);
/// How long a worker may take to end after Ctrl+C.
const PATIENCE: Duration = Duration::from_secs(10);

/// For how many seconds the workers before this one have run, or None if this is none.
pub fn worked_before() -> Option<f64> {
    std::env::var(WORKER).ok()?.parse().ok()
}

/// Runs `work`. If that takes longer than `limit`, this program ends with the code that
/// `code` gives then.
pub fn unless_stuck<T>(
    limit: Duration,
    code: &(dyn Fn() -> u32 + Sync),
    work: impl FnOnce() -> T,
) -> T {
    let (done, waiting) = channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            if waiting.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
                let code = code();
                warn(match code {
                    AGAIN => "The audio driver hangs. Starting again.",
                    _ => "The audio driver hangs. Ending anyway.",
                });
                screen::finish();
                end(code)
            }
        });
        // Also ends the thread above if this panics.
        let _done = done;
        work()
    })
}

/// Ends at once, without asking the driver's DLL to clean up, as that may hang too.
#[cfg(windows)]
fn end(code: u32) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: plain system calls. Everything this program has is freed by the system.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
    std::process::abort()
}

#[cfg(not(windows))]
fn end(_: u32) -> ! {
    std::process::abort()
}

/// Whether a worker that ended like this has to be replaced, and at once or later.
fn replace(status: ExitStatus) -> Option<Duration> {
    // Other systems give no code if it crashed.
    let code = status.code().map_or(PANICKED, |code| code as u32);
    match code {
        AGAIN => Some(Duration::ZERO),
        INTERRUPTED => None,
        // Windows uses this range for programs that crash.
        PANICKED | 0xC000_0000..0xD000_0000 => Some(PAUSE),
        _ => None,
    }
}

/// Does the work in workers until one ends as it should, and then ends like that.
pub fn supervise() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let interrupts = Arc::new(AtomicU32::new(0));
    let on_ctrl_c = Arc::clone(&interrupts);
    // The worker gets it too. This one has to stay until that has ended, or else the
    // console would be given back too early.
    ctrlc::set_handler(move || {
        on_ctrl_c.fetch_add(1, Relaxed);
    })?;
    let program = std::env::current_exe()?;
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let run = |seconds: f64| {
        let mut command = Command::new(&program);
        command.args(&arguments).env(WORKER, seconds.to_string());
        command.spawn()
    };
    // Those were for a program that is gone.
    osa_live::forget_stop(PROGRAM);
    let code = watch(run, &interrupts, &|| osa_live::forget_stop(PROGRAM));
    if interrupts.load(Relaxed) == 0 && matches!(code, Ok(code) if code == ExitCode::SUCCESS) {
        // The worker did this itself, unless it crashed on the way.
        osa_live::report::forget(PROGRAM);
    }
    code
}

/// `asked_to_stop` says whether somebody asked a worker to end that crashed before it did.
fn watch(
    run: impl Fn(f64) -> std::io::Result<Child>,
    interrupts: &AtomicU32,
    asked_to_stop: &dyn Fn() -> bool,
) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let started = Instant::now();
    let interrupted = || interrupts.load(Relaxed) > 0;
    let group = group::Group::new();
    loop {
        let mut worker = run(started.elapsed().as_secs_f64())?;
        group.add(&worker);
        let mut asked = None;
        let status = loop {
            if let Some(status) = worker.try_wait()? {
                break status;
            }
            if interrupted() {
                let asked = *asked.get_or_insert_with(Instant::now);
                // A driver that is stuck inside Windows can keep it from ever ending.
                if interrupts.load(Relaxed) > 1 || asked.elapsed() > PATIENCE {
                    return Ok(ExitCode::FAILURE);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        match replace(status) {
            // Some drivers crash when they are closed. That is no reason to go on.
            Some(_) if !interrupted() && asked_to_stop() => return Ok(ExitCode::SUCCESS),
            Some(pause) if !interrupted() => {
                if !pause.is_zero() {
                    warn(format!("It crashed ({status}). Starting again."));
                }
                let ended = Instant::now();
                let mut asked = false;
                while ended.elapsed() < pause && !interrupted() && !asked {
                    std::thread::sleep(Duration::from_millis(50));
                    asked = asked_to_stop();
                }
                if interrupted() || asked {
                    return Ok(ExitCode::SUCCESS);
                }
            }
            _ if status.success() => return Ok(ExitCode::SUCCESS),
            _ => return Ok(ExitCode::FAILURE),
        }
    }
}

/// Ends the worker when this program ends, even if somebody ends it by force.
/// Otherwise it would go on unseen, and keep the device.
#[cfg(windows)]
mod group {
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::ptr::null;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    pub struct Group(HANDLE);

    impl Group {
        /// Without a group, everything else still works.
        pub fn new() -> Self {
            // SAFETY: zero is a valid value for every field, and the pointer and the
            // size describe `limits`.
            unsafe {
                let job = CreateJobObjectW(null(), null());
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of_val(&limits) as u32,
                );
                Self(job)
            }
        }

        pub fn add(&self, worker: &Child) {
            // SAFETY: both handles are open.
            unsafe { AssignProcessToJobObject(self.0, worker.as_raw_handle()) };
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            // SAFETY: nobody else closes it.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(not(windows))]
mod group {
    pub struct Group;

    impl Group {
        pub fn new() -> Self {
            Self
        }

        pub fn add(&self, _: &std::process::Child) {}
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    const LIMIT: Duration = Duration::from_millis(500);
    /// What the worker, which is this test again, should do each time.
    const PLAN: &str = "OSA_TEST_PLAN";
    /// Where it says that it ran.
    const REPORT: &str = "OSA_TEST_REPORT";

    fn play_the_worker(plan: &str) {
        let report = PathBuf::from(std::env::var_os(REPORT).unwrap());
        let before = std::fs::read_to_string(&report).unwrap_or_default();
        let times = before.lines().count();
        let line = format!("{} {}\n", std::process::id(), worked_before().unwrap());
        std::fs::write(&report, before + &line).unwrap();
        match plan.split(' ').nth(times).unwrap() {
            "hang" => unless_stuck(LIMIT, &|| AGAIN, || {
                std::thread::sleep(Duration::from_secs(3600));
            }),
            "hang-at-the-end" => unless_stuck(LIMIT, &|| 0, || {
                std::thread::sleep(Duration::from_secs(3600));
            }),
            "crash" => end(0xC000_0005),
            "fail" => end(1),
            "wait" => std::thread::sleep(Duration::from_secs(3600)),
            "work" => assert_eq!(unless_stuck(LIMIT, &|| AGAIN, || 5), 5),
            other => unreachable!("{other}"),
        }
    }

    /// Runs the test with this name as the worker. Returns what the supervisor says and
    /// for how long each worker found the work to have gone on.
    fn supervise(
        plan: &str,
        interrupts: &AtomicU32,
        stop: bool,
        report: &Path,
    ) -> (ExitCode, Vec<f64>) {
        let _ = std::fs::remove_file(report);
        let run = |seconds: f64| {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "restart::tests::workers_are_replaced_if_needed"])
                .env(WORKER, seconds.to_string())
                .env(PLAN, plan)
                .env(REPORT, report);
            command.spawn()
        };
        let code = watch(run, interrupts, &|| stop).unwrap();
        let text = std::fs::read_to_string(report).unwrap();
        let times = text.lines().map(|line| line.split_once(' ').unwrap().1);
        (code, times.map(|time| time.parse().unwrap()).collect())
    }

    #[test]
    fn workers_are_replaced_if_needed() {
        if let Ok(plan) = std::env::var(PLAN) {
            return play_the_worker(&plan);
        }
        let report = std::env::temp_dir().join(format!("osa-workers-{}", std::process::id()));
        let never = AtomicU32::new(0);
        let (code, times) = supervise("hang crash hang work", &never, false, &report);
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(times.len(), 4);
        assert!(times.is_sorted() && times[0] < 0.5 && times[3] > 3.0);
        for (plan, expected) in [
            ("hang fail", ExitCode::FAILURE),
            ("hang-at-the-end", ExitCode::SUCCESS),
        ] {
            let (code, times) = supervise(plan, &never, false, &report);
            assert_eq!((code, times.len()), (expected, plan.split(' ').count()));
        }
        // It was asked to stop, and the driver crashed while it did.
        let (code, times) = supervise("crash", &never, true, &report);
        assert_eq!((code, times.len()), (ExitCode::SUCCESS, 1));
        // Ctrl+C twice, while it does not react. It must not stay behind.
        let twice = AtomicU32::new(0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !std::fs::exists(&report).unwrap() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                std::thread::sleep(Duration::from_millis(200));
                twice.store(2, Relaxed);
            });
            std::fs::remove_file(&report).unwrap();
            let (code, _) = supervise("wait", &twice, false, &report);
            assert_eq!(code, ExitCode::FAILURE);
        });
        let text = std::fs::read_to_string(&report).unwrap();
        let worker = text.split_once(' ').unwrap().0;
        let started = Instant::now();
        while is_running(worker.parse().unwrap()) {
            assert!(started.elapsed() < Duration::from_secs(5), "it stayed");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::remove_file(report).unwrap();
    }

    fn is_running(id: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: the handle is only used while it is open.
        unsafe {
            let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, id);
            if process.is_null() {
                return false;
            }
            let state = WaitForSingleObject(process, 0);
            CloseHandle(process);
            state == WAIT_TIMEOUT
        }
    }
}
