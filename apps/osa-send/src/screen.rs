//! Prints without ever waiting for the console.
//!
//! A console stops taking text while somebody has marked some of it, which one
//! accidental click in the window can do. Whatever waits for that would stand still,
//! such as bringing back a device that was unplugged.

use std::io::{IsTerminal, Write};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// More text than this is thrown away while the console takes none.
const QUEUE: usize = 256;
/// How long to wait at the end until everything is printed.
const PATIENCE: Duration = Duration::from_secs(1);

enum Message {
    Say(String),
    Warn(String),
    /// There is a new picture in `LIVE`.
    Live,
    Finish(Sender<()>),
}

static QUEUED: LazyLock<SyncSender<Message>> = LazyLock::new(|| {
    let (sender, messages) = sync_channel(QUEUE);
    std::thread::spawn(move || print(&messages));
    sender
});
/// The newest picture. Older ones are not worth printing.
static LIVE: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// Whether what was printed can be replaced, which files and some consoles cannot do.
pub fn can_replace() -> bool {
    std::io::stdout().is_terminal() && understands_codes()
}

/// Older consoles print the codes for moving around as they are, until they are told
/// what these mean.
#[cfg(windows)]
fn understands_codes() -> bool {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE,
        SetConsoleMode,
    };
    let mut mode = 0;
    // SAFETY: plain system calls, and the pointer is to a variable.
    unsafe {
        let console = GetStdHandle(STD_OUTPUT_HANDLE);
        GetConsoleMode(console, &raw mut mode) != 0
            && SetConsoleMode(console, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(not(windows))]
fn understands_codes() -> bool {
    true
}

fn live() -> std::sync::MutexGuard<'static, Option<Vec<String>>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn print(messages: &Receiver<Message>) {
    // How many lines the next picture replaces.
    let mut drawn = 0;
    for message in messages {
        let mut out = std::io::stdout();
        // Nobody may be there to read it, which does not matter.
        let _ = match message {
            Message::Say(text) => {
                drawn = 0;
                writeln!(out, "{text}")
            }
            Message::Warn(text) => {
                drawn = 0;
                writeln!(std::io::stderr(), "{text}")
            }
            Message::Live => {
                let Some(rows) = live().take() else {
                    continue;
                };
                let mut picture = String::new();
                if drawn > 0 {
                    picture += &format!("\x1b[{drawn}A");
                }
                for row in &rows {
                    picture += &format!("\x1b[2K{row}\n");
                }
                drawn = rows.len();
                write!(out, "{picture}")
            }
            Message::Finish(done) => {
                let _ = done.send(());
                Ok(())
            }
        };
        let _ = out.flush();
    }
}

fn queue(message: Message) {
    let _ = QUEUED.try_send(message);
}

pub fn line(text: String) {
    queue(Message::Say(text));
}

/// Prints something that went wrong.
pub fn warn(text: impl Into<String>) {
    queue(Message::Warn(text.into()));
}

/// Shows lines that replace those of the last time.
pub fn show(rows: Vec<String>) {
    // If there is one already, the message about it is still on its way.
    if live().replace(rows).is_none() {
        queue(Message::Live);
    }
}

/// Waits until everything is printed, but not for long.
pub fn finish() {
    let started = Instant::now();
    let (done, printed) = channel();
    let mut message = Message::Finish(done);
    while let Err(TrySendError::Full(unsent)) = QUEUED.try_send(message) {
        if started.elapsed() > PATIENCE {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        message = unsent;
    }
    let _ = printed.recv_timeout(PATIENCE.saturating_sub(started.elapsed()));
}

/// Like `println!`, but never waits.
macro_rules! say {
    ($($text:tt)*) => { $crate::screen::line(format!($($text)*)) };
}
pub(crate) use say;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_console_that_takes_nothing_holds_nobody_up() {
        // Printing needs this lock, so nothing is printed while this has it.
        let blocked = std::io::stdout().lock();
        let started = Instant::now();
        for number in 0..10_000 {
            say!("line {number}");
            show(vec![format!("level {number}")]);
        }
        assert!(started.elapsed() < Duration::from_millis(500));
        finish();
        assert!(started.elapsed() < PATIENCE + Duration::from_millis(500));
        drop(blocked);
        // It recovers.
        std::thread::sleep(Duration::from_millis(200));
        let started = Instant::now();
        finish();
        assert!(started.elapsed() < PATIENCE);
    }
}
