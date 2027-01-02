//! Installs OpenStage Audio, updates it, and removes it again.

// Without this, Windows would open a console too.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod install;
#[cfg(windows)]
mod package;
#[cfg(windows)]
mod system;
#[cfg(windows)]
mod window;
#[cfg(windows)]
mod work;

#[cfg(not(windows))]
fn main() {
    eprintln!("This only works on Windows.");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    use osa_desktop::shell::{self, Options};
    use work::{Task, work};

    const USAGE: &str = "osa-setup: [--install|--uninstall] [--quiet] [--with-settings]";
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        ["pack", folder, to] => {
            return match pack(folder.as_ref(), to.as_ref()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            };
        }
        ["--apply", "install"] => return work::apply_and_tell(Task::Install),
        ["--apply", "uninstall"] => {
            let with_settings = false; // that is up to the other part
            return work::apply_and_tell(Task::Uninstall { with_settings });
        }
        _ => {}
    }
    osa_live::journal::open("setup");
    let has = |word: &str| words.contains(&word);
    let known = ["--install", "--uninstall", "--quiet", "--with-settings"];
    if !words.iter().all(|word| known.contains(word)) {
        shell::tell("OpenStage Audio Setup", USAGE);
        return ExitCode::FAILURE;
    }
    let removing = has("--uninstall") || work::is_installed_copy() && !has("--install");
    if has("--quiet") {
        let with_settings = has("--with-settings");
        let task = match removing {
            true => Task::Uninstall { with_settings },
            false => Task::Install,
        };
        return match work(task) {
            Ok(more) => {
                if let Some(more) = more {
                    eprintln!("{more}");
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        };
    }
    let options = Options {
        name: "installer",
        title: "OpenStage Audio Setup",
        size: [520.0, 470.0],
        least: [480.0, 420.0],
        remembers: false,
    };
    shell::run(options, move |ctx| window::Setup::new(ctx, removing))
}

/// Makes the installer that people get, from a folder with everything that it installs.
#[cfg(windows)]
fn pack(folder: &std::path::Path, to: &std::path::Path) -> osa_desk::Result<()> {
    let this = std::env::current_exe()?;
    let program = match package::Package::open(&this)? {
        Some(package) => package.program()?,
        None => std::fs::read(&this)?,
    };
    let package = package::pack(&program, folder, env!("CARGO_PKG_VERSION"), to)?;
    for packed in package.files() {
        println!("{} ({} KB)", packed.name, packed.size / 1024);
    }
    Ok(())
}
