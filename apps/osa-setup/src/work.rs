//! Installs and removes, from the side of the user who wants that.
//!
//! Only the part that changes Windows runs with the rights of an administrator. That may
//! be another user, so everything about this user's files and programs happens here.

use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use osa_desk::programs::{self, LAUNCH, PLAYER, SENDER};
use osa_desk::remote::{self, Act, WINDOWS};
use osa_desk::{Result, autostart};
use osa_live::Port;
use osa_live::journal::{self, Severity};
use osa_live::report::running;
use osa_transport::{MIX_PORT, SEND_PORT};
use serde_json::json;

use crate::install::{self, Outcome, SETUP};
use crate::package::Package;
use crate::system;

/// What the part with more rights says, in a file that only it can write.
pub const RESULT: &str = "setup-problem.txt";
const REFUSED: &str = "Windows did not get your permission, so nothing has changed";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Task {
    Install,
    Uninstall { with_settings: bool },
}

pub fn package() -> Result<Package> {
    let program = std::env::current_exe()?;
    Package::open(&program)?.ok_or_else(|| {
        "this is only the part that removes OpenStage Audio. To install it, run the whole \
         installer"
            .into()
    })
}

/// The part that needs the rights of an administrator.
fn apply(task: Task) -> Result<Outcome> {
    let places = system::places()?;
    match task {
        Task::Install => install::install(&package()?, &places),
        Task::Uninstall { .. } => install::uninstall(&places),
    }
}

/// Runs in the program that Windows started with more rights.
pub fn apply_and_tell(task: Task) -> std::process::ExitCode {
    // Trying things in a folder never needs more rights. Somebody else may have asked.
    if system::practice().is_some() {
        return 1.into();
    }
    let result = apply(task).map_err(|err| err.to_string());
    let code = match &result {
        Ok(outcome) => code_of(outcome),
        Err(_) => FAILED,
    };
    // Otherwise, the code says enough.
    if let (Err(problem), Ok(folder)) = (result, system::programs()) {
        let _ = std::fs::create_dir_all(&folder);
        let _ = std::fs::write(folder.join(RESULT), problem);
    }
    code.into()
}

/// Nothing that worked has this code, since those are even.
const FAILED: u8 = 1;

fn code_of(outcome: &Outcome) -> u8 {
    u8::from(outcome.in_use) << 1
        | u8::from(outcome.driver_in_use) << 2
        | u8::from(outcome.firewall_closed) << 3
}

fn outcome_of(code: u32) -> Option<Outcome> {
    let outcome = Outcome {
        in_use: code & 2 != 0,
        driver_in_use: code & 4 != 0,
        firewall_closed: code & 8 != 0,
    };
    // Windows has codes of its own for programs that did not get to the end.
    (u32::from(code_of(&outcome)) == code).then_some(outcome)
}

fn apply_elevated(task: Task) -> Result<Outcome> {
    if system::practice().is_some() || system::is_elevated() {
        return apply(task);
    }
    let word = match task {
        Task::Install => "install",
        Task::Uninstall { .. } => "uninstall",
    };
    let code = system::run_elevated(&format!("--apply {word}"))?.ok_or(REFUSED)?;
    let path = system::programs()?.join(RESULT);
    match outcome_of(code) {
        Some(outcome) => Ok(outcome),
        None => {
            let problem = std::fs::read_to_string(path).ok();
            let problem = problem.filter(|_| code == u32::from(FAILED));
            Err(problem
                .unwrap_or_else(|| format!("it stopped with the code {code:#x}"))
                .into())
        }
    }
}

/// Does all of it. Returns what people still have to do, if anything.
pub fn work(task: Task) -> Result<Option<String>> {
    let result = match task {
        Task::Install => install_here(),
        Task::Uninstall { with_settings } => uninstall_here(with_settings),
    };
    let (level, event, text) = match (&result, task) {
        (Err(err), _) => (
            Severity::Error,
            "setup-failed",
            format!("It did not work: {err}"),
        ),
        (Ok(more), Task::Install) => {
            let version = env!("CARGO_PKG_VERSION");
            let text = format!("OpenStage Audio {version} was installed. {}", text_of(more));
            (Severity::Info, "installed", text)
        }
        (Ok(more), _) => {
            let text = format!("OpenStage Audio was removed. {}", text_of(more));
            (Severity::Info, "removed", text)
        }
    };
    let gone = matches!(
        task,
        Task::Uninstall {
            with_settings: true
        }
    ) && result.is_ok();
    if !gone {
        journal::write(level, event, text.trim_end(), json!({}));
    }
    result
}

fn text_of(more: &Option<String>) -> &str {
    more.as_deref().unwrap_or_default()
}

/// Closes the windows, which would show an old version otherwise. Audio goes on.
fn close_windows() {
    for window in WINDOWS {
        let _ = remote::ask(window, Act::Close);
    }
}

/// A program that runs now, and how to start it again.
struct Running {
    program: &'static str,
    /// None if it is an old version, which does not say.
    options: Option<Vec<String>>,
}

fn running_programs() -> Vec<Running> {
    // Not what was chosen in the Controller, since somebody may have started it in another
    // way. Test tones instead of a console would not be a nice surprise.
    let find = |program| {
        let options = programs::options_of(&running(program)?);
        Some(Running { program, options })
    };
    [SENDER, PLAYER].into_iter().filter_map(find).collect()
}

/// What people should know before they install.
pub fn warning() -> Option<String> {
    let names = running_programs();
    let names: Vec<_> = names
        .iter()
        .map(|running| name_of(running.program))
        .collect();
    let what = names.join(" and ");
    (!names.is_empty()).then(|| {
        format!(
            "This computer runs {what} now. That stops for some seconds, and then goes on \
             with the new version. Wait if somebody is listening."
        )
    })
}

/// What people should know if this would change the files of somebody else.
pub fn wrong_user((this, logged_in): &(String, String), removing: bool) -> String {
    let end = if removing {
        format!("It would only remove the settings of {this}.")
    } else {
        "Windows asks for permission by itself.".into()
    };
    format!(
        "This was opened as {this}, but {logged_in} is logged in. Cancel, and open it without \
         \"Run as administrator\". {end}"
    )
}

fn name_of(program: &str) -> &'static str {
    match program {
        SENDER => "the sender",
        _ => "the mix player",
    }
}

/// Programs from before the first installer, which do not say that they are running.
fn old_programs() -> Vec<&'static str> {
    let is_old = |&(program, port): &(&str, u16)| {
        running(program).is_none() && Port::open(([0, 0, 0, 0], port).into()).is_err()
    };
    let all = [(SENDER, SEND_PORT), (PLAYER, MIX_PORT)].into_iter();
    all.filter(is_old)
        .map(|(program, _)| name_of(program))
        .collect()
}

fn install_here() -> Result<Option<String>> {
    let outcome = apply_elevated(Task::Install)?;
    close_windows();
    let folder = system::programs()?;
    if system::practice().is_none()
        && let Err(err) = autostart::move_to(&folder)
    {
        let text = format!("What starts with Windows still does so from its old place: {err}");
        journal::write(Severity::Warning, "autostart", &text, json!({}));
    }
    let mut by_hand = old_programs();
    for Running { program, options } in running_programs() {
        let again = options.ok_or("nobody knows how").and_then(|options| {
            programs::stop(program).map_err(|_| "it goes on")?;
            launch(&folder.join("osa-controller.exe"), program, &options).map_err(|_| "no")
        });
        if again.is_err() {
            by_hand.push(name_of(program));
        }
    }
    let mut left = Vec::new();
    if !by_hand.is_empty() {
        let what = by_hand.join(" and ");
        left.push(format!(
            "Close {what}. Then start it in the OSA Controller, on the page This computer, to \
             use the new version."
        ));
    }
    if outcome.driver_in_use {
        left.push("Close your DAW, and open it again, to use the new version.".into());
    }
    if outcome.firewall_closed {
        let text = "The Windows firewall could not be opened, so other computers may not reach \
                    this one. Allow the UDP ports 47800 to 47803 there, or ask whoever looks \
                    after this computer.";
        journal::write(Severity::Error, "firewall-closed", text, json!({}));
        left.push(text.into());
    }
    Ok(Some(left.join("\n\n")).filter(|left| !left.is_empty()))
}

fn launch(controller: &Path, program: &str, options: &[String]) -> Result<()> {
    Command::new(controller)
        .args([LAUNCH, program])
        .args(options)
        .spawn()?;
    Ok(())
}

fn uninstall_here(with_settings: bool) -> Result<Option<String>> {
    // Windows asks first, so that a No changes nothing at all.
    let outcome = apply_elevated(Task::Uninstall { with_settings })?;
    close_windows();
    for program in [SENDER, PLAYER] {
        let _ = programs::stop(program);
    }
    if system::practice().is_none() {
        let _ = autostart::off();
    }
    if with_settings {
        // Programs that were just told to stop may write a last time.
        std::thread::sleep(Duration::from_millis(500));
        let folder = osa_live::folder()?;
        delete_settings(&folder)
            .map_err(|err| format!("{} could not be emptied: {err}", folder.display()))?;
    }
    let text = "Your DAW still uses the audio device. It is gone once you close the DAW.";
    Ok(outcome.driver_in_use.then(|| text.to_owned()))
}

/// Deletes what OpenStage Audio keeps for this user, and nothing that somebody else put
/// there.
fn delete_settings(folder: &Path) -> std::io::Result<()> {
    const FOLDERS: [&str; 3] = ["logs", "running", "setups"];
    const FILES: [&str; 7] = [
        "computer.txt",
        "device-id.txt",
        "sending.json",
        "settings.txt",
        "speakers.txt",
        "status.txt",
        "system-code.bin",
    ];
    let entries = match std::fs::read_dir(folder) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is = |start: &str, end: &str| name.starts_with(start) && name.ends_with(end);
        let numbered = is("connection-", ".txt") || is("channels-", ".txt");
        // Files that were being written when something stopped end with tmp.
        if numbered || is("window-", ".json") || is("", ".tmp") || FILES.contains(&&*name) {
            std::fs::remove_file(entry.path())?;
        } else if FOLDERS.contains(&&*name) {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    // Only works if nothing else is in there, which is how it should be.
    let _ = std::fs::remove_dir(folder);
    Ok(())
}

/// Opens a program that was just installed.
pub fn open_controller() -> Result<()> {
    Command::new(system::programs()?.join("osa-controller.exe")).spawn()?;
    Ok(())
}

/// Whether this is the copy among the installed programs, which can only remove them.
pub fn is_installed_copy() -> bool {
    let here = std::env::current_exe().ok();
    let there = system::programs().ok().map(|folder| folder.join(SETUP));
    here.is_some() && here == there
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_say_how_it_went() {
        for code in 0..16 {
            let outcome = outcome_of(code);
            assert_eq!(outcome.is_some(), code % 2 == 0, "{code}");
            assert!(outcome.is_none_or(|outcome| u32::from(code_of(&outcome)) == code));
        }
        assert_eq!(outcome_of(0xC000_0005), None);
    }

    #[test]
    fn only_our_own_files_are_deleted() {
        let folder = std::env::temp_dir().join(format!("osa-settings-{}", std::process::id()));
        delete_settings(&folder).unwrap(); // there is nothing
        let fill = |names: &[&str]| {
            std::fs::create_dir_all(folder.join("logs")).unwrap();
            for name in names {
                std::fs::write(folder.join(name), "x").unwrap();
            }
        };
        let ours = [
            "system-code.bin",
            "connection-0.txt",
            "logs/2027-01-02.jsonl",
        ];
        fill(&ours);
        delete_settings(&folder).unwrap();
        assert!(!folder.exists());

        fill(&ours);
        fill(&["my notes.txt"]);
        delete_settings(&folder).unwrap();
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().collect();
        assert_eq!(left.len(), 1);
        assert!(folder.join("my notes.txt").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
