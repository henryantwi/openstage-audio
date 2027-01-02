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
use osa_live::journal::{self, Severity};
use osa_live::report::running;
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
        Ok(outcome) if outcome.driver_in_use => IN_USE_BY_DAW,
        Ok(outcome) if outcome.in_use => IN_USE,
        Ok(_) => 0,
        Err(_) => 1,
    };
    // Otherwise, the code says enough.
    if let (Err(problem), Ok(folder)) = (result, system::programs()) {
        let _ = std::fs::create_dir_all(&folder);
        let _ = std::fs::write(folder.join(RESULT), problem);
    }
    code.into()
}

const IN_USE: u8 = 2;
const IN_USE_BY_DAW: u8 = 3;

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
    match u8::try_from(code) {
        Ok(0) => Ok(Outcome::default()),
        Ok(code @ (IN_USE | IN_USE_BY_DAW)) => Ok(Outcome {
            in_use: true,
            driver_in_use: code == IN_USE_BY_DAW,
        }),
        _ => {
            let problem = std::fs::read_to_string(path).ok().filter(|_| code == 1);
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
        let report = running(program)?;
        let options = report.notes.get("options");
        Some(Running {
            program,
            options: options.and_then(|options| serde_json::from_value(options.clone()).ok()),
        })
    };
    [SENDER, PLAYER].into_iter().filter_map(find).collect()
}

fn install_here() -> Result<Option<String>> {
    let outcome = apply_elevated(Task::Install)?;
    close_windows();
    let folder = system::programs()?;
    let mut by_hand = outcome
        .driver_in_use
        .then_some("your DAW")
        .into_iter()
        .collect::<Vec<_>>();
    for Running { program, options } in running_programs() {
        let again = options.ok_or("nobody knows how").and_then(|options| {
            programs::stop(program).map_err(|_| "it goes on")?;
            launch(&folder.join("osa-controller.exe"), program, &options).map_err(|_| "no")
        });
        if again.is_err() {
            by_hand.push(match program {
                SENDER => "the sender",
                _ => "the mix player",
            });
        }
    }
    if by_hand.is_empty() {
        return Ok(None);
    }
    let what = by_hand.join(" and ");
    Ok(Some(format!(
        "Close {what}, and open it again, to use the new version."
    )))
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
