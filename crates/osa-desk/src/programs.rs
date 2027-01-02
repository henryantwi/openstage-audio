//! The programs of this computer: starts, stops and looks after them.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use osa_live::report::{Report, running};
use serde::{Deserialize, Serialize};

use crate::Result;
use crate::autostart;

/// The program that sends a console or another device.
pub const SENDER: &str = "osa-send";
/// The program that plays a mix.
pub const PLAYER: &str = "osa-listen";

/// Listing devices opens each audio driver, and some take their time.
const LIST_TIMEOUT: Duration = Duration::from_secs(25);
const START_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
/// Starts a program for somebody else, and ends. Only the Controller knows it.
pub const LAUNCH: &str = "--launch";

/// An audio device that can be captured or played on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    /// Such as `ASIO`.
    pub system: String,
    pub channels: u16,
}

/// What to send from this computer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sending {
    /// None sends test tones.
    pub device: Option<String>,
    pub system: Option<String>,
    /// None sends all that the device has.
    pub channels: Option<u16>,
}

impl Sending {
    fn path() -> Result<PathBuf> {
        Ok(osa_live::folder()?.join("sending.json"))
    }

    /// What was chosen last, if anything.
    pub fn load() -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::path().ok()?).ok()?).ok()
    }

    pub fn save(&self) -> Result<()> {
        let text = serde_json::to_vec_pretty(self)?;
        Ok(osa_live::write_file(&Self::path()?, &text)?)
    }

    /// What a program sends that was started with these options. None if they say more
    /// than can be chosen here.
    pub fn of(options: &[String]) -> Option<Self> {
        let mut sending = Self::default();
        for option in options.chunks(2) {
            let [name, value] = option else { return None };
            match name.as_str() {
                "--device" => sending.device = Some(value.clone()),
                "--host" => sending.system = Some(value.clone()),
                "--channels" => sending.channels = Some(value.parse().ok()?),
                _ => return None,
            }
        }
        Some(sending)
    }

    pub fn options(&self) -> Vec<String> {
        let mut options = Vec::new();
        if let Some(device) = &self.device {
            options.extend(["--device".into(), device.clone()]);
            if let Some(system) = &self.system {
                options.extend(["--host".into(), system.clone()]);
            }
        }
        if let Some(channels) = self.channels {
            options.extend(["--channels".into(), channels.to_string()]);
        }
        options
    }
}

/// Where a program is: next to this one.
pub fn path_of(program: &str) -> Result<PathBuf> {
    let file = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::current_exe()?.with_file_name(file);
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "{program} is not installed here. It should be {}",
            path.display()
        )
        .into())
    }
}

/// The options that a running program was started with. Older versions do not say.
pub fn options_of(report: &Report) -> Option<Vec<String>> {
    serde_json::from_value(report.notes.get("options")?.clone()).ok()
}

/// Keeps what this program writes to for itself. Otherwise, a program that goes on when
/// this one ends would hold it open, and whoever reads it would wait forever.
#[cfg(windows)]
fn keep_outputs() {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: the handles are this program's own, and Windows refuses missing ones.
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
}

/// A program without a window of its own gets none from Windows either.
fn hidden(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
}

/// Starts a program that goes on when this one ends.
pub fn launch(program: &str, options: &[String]) -> Result<()> {
    let mut command = Command::new(path_of(program)?);
    command.args(options);
    hidden(&mut command);
    #[cfg(windows)]
    keep_outputs();
    command.spawn()?;
    Ok(())
}

/// Starts a program, and waits until it works.
pub fn start(program: &str, options: &[String]) -> Result<Report> {
    if running(program).is_some() {
        return Err(format!("{program} runs already").into());
    }
    osa_live::forget_stop(program);
    launch(program, options)?;
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        if let Some(report) = running(program) {
            return Ok(report);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("{program} did not start. Its reason is in the log").into())
}

/// Asks a program to end, and waits until it has.
pub fn stop(program: &str) -> Result<()> {
    if running(program).is_none() {
        return Ok(());
    }
    osa_live::write_file(&osa_live::stop_path(program)?, b"")?;
    let started = Instant::now();
    while running(program).is_some() {
        if started.elapsed() > STOP_TIMEOUT {
            // Or else it would stop much later, when nobody expects that any more.
            osa_live::forget_stop(program);
            return Err(format!("{program} does not stop").into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    osa_live::forget_stop(program);
    Ok(())
}

/// The devices that a program can use. This can take many seconds.
pub fn devices(program: &str) -> Result<Vec<Device>> {
    let mut command = Command::new(path_of(program)?);
    hidden(&mut command);
    let mut child = command
        .arg("--list-devices")
        .stdout(Stdio::piped())
        .spawn()?;
    let mut output = child.stdout.take().ok_or("its output is missing")?;
    let reading = std::thread::spawn(move || {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut output, &mut text).map(|_| text)
    });
    let started = Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() > LIST_TIMEOUT {
            let _ = child.kill();
            return Err("an audio driver does not answer. Unplug the device, and try again".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let text = reading.join().map_err(|_| "its output cannot be read")??;
    Ok(serde_json::from_str(&text).map_err(|_| "the devices cannot be listed")?)
}

/// Whether a program starts with Windows.
pub fn starts_with_windows(program: &str) -> bool {
    autostart::list().is_ok_and(|list| list.iter().any(|(name, _)| *name == program))
}

/// Starts a program with Windows, without a window for those that have none.
pub fn start_with_windows(program: &str, options: &[String]) -> Result<()> {
    let options: Vec<_> = options.iter().map(String::as_str).collect();
    let path = path_of(program)?;
    path_of("osa-controller")?;
    let folder = path.parent().ok_or("its folder is missing")?;
    let line = autostart::line_for(program, folder, &options)?;
    autostart::set(program, Some(&line))
}

pub fn do_not_start_with_windows(program: &str) -> Result<()> {
    autostart::set(program, None)
}

/// Where the ASIO driver is, if it is installed.
#[cfg(windows)]
pub fn driver() -> Option<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    let asio = root.open_subkey(r"SOFTWARE\ASIO\OpenStage Audio").ok()?;
    let class: String = asio.get_value("CLSID").ok()?;
    let server = format!(r"SOFTWARE\Classes\CLSID\{class}\InprocServer32");
    let path: String = root.open_subkey(server).ok()?.get_value("").ok()?;
    Some(PathBuf::from(path)).filter(|path| path.is_file())
}

#[cfg(not(windows))]
pub fn driver() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_to_send_becomes_options() {
        assert_eq!(Sending::default().options(), Vec::<String>::new());
        let sending = Sending {
            device: Some("WING USB".into()),
            system: Some("ASIO".into()),
            channels: Some(48),
        };
        let expected = ["--device", "WING USB", "--host", "ASIO", "--channels", "48"];
        assert_eq!(sending.options(), expected);
        assert_eq!(Sending::of(&sending.options()), Some(sending));
        assert_eq!(Sending::of(&["--port".into(), "5".into()]), None);
        assert_eq!(Sending::of(&["10.0.0.1".into()]), None);
    }
}
