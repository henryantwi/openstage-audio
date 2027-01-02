//! Lets another program of this computer ask this one to end.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static REQUESTED: AtomicBool = AtomicBool::new(false);

/// Creating this file asks a program to end.
pub fn stop_path(program: &str) -> io::Result<PathBuf> {
    Ok(crate::folder()?
        .join("running")
        .join(format!("{program}.stop")))
}

/// A program that is ending because of that renames it to this. It is still there if the
/// program crashes on the way.
fn stopping_path(program: &str) -> io::Result<PathBuf> {
    Ok(stop_path(program)?.with_extension("stopping"))
}

/// Looks for the request, and takes it.
pub(crate) fn look(program: &str) {
    let taken = stop_path(program)
        .and_then(|from| std::fs::rename(from, stopping_path(program)?))
        .is_ok();
    if taken {
        REQUESTED.store(true, Relaxed);
    } else if stopping_path(program).is_ok_and(|path| matches!(path.try_exists(), Ok(false))) {
        // Whoever asked did not want to wait any longer, and said that it goes on.
        REQUESTED.store(false, Relaxed);
    }
}

/// Forgets requests that were for somebody else. Returns whether there was one.
pub fn forget_stop(program: &str) -> bool {
    // Both of them, so this must not end at the first one.
    let remove = |path: io::Result<PathBuf>| path.and_then(std::fs::remove_file).is_ok();
    let (stop, stopping) = (remove(stop_path(program)), remove(stopping_path(program)));
    stop || stopping
}

/// Whether somebody asked this program to end. A `Network` has to run for this.
pub fn stop_requested() -> bool {
    REQUESTED.load(Relaxed)
}
