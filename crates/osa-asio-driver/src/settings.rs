//! Files next to the settings file, and a way to open that.

use std::io::ErrorKind;
use std::path::Path;

use osa_live::settings::{TEMPLATE, path};

/// The program with the settings, which the installer puts next to this driver.
const WINDOW: &str = "osa-soundcard.exe";

/// Lets people change the settings, in a window of ours if there is one.
pub fn open() -> std::io::Result<()> {
    let window = crate::dll_path().map(|dll| Path::new(&dll).with_file_name(WINDOW));
    match window {
        Ok(window) if window.is_file() => {
            std::process::Command::new(window).spawn()?;
            Ok(())
        }
        _ => edit(),
    }
}

/// Opens the settings file in Notepad, creating it if needed.
fn edit() -> std::io::Result<()> {
    let path = path().ok_or(ErrorKind::NotFound)?;
    if !path.exists() {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&path, TEMPLATE)?;
    }
    std::process::Command::new("notepad.exe")
        .arg(path)
        .spawn()?;
    Ok(())
}

/// Replaces the status file next to the settings file.
///
/// Failures are ignored: the status is a convenience, and audio matters more.
pub fn write_status(text: &str) {
    let Some(path) = path().map(|path| path.with_file_name("status.txt")) else {
        return;
    };
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(path, text);
}
