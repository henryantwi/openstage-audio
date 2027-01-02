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

/// Looks for that file, and removes it.
pub(crate) fn look(program: &str) {
    if stop_path(program).is_ok_and(|path| std::fs::remove_file(path).is_ok()) {
        REQUESTED.store(true, Relaxed);
    }
}

/// Whether somebody asked this program to end. A `Network` has to run for this.
pub fn stop_requested() -> bool {
    REQUESTED.load(Relaxed)
}
