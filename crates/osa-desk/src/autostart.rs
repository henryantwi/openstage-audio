//! Starts programs with Windows, for the person who is logged in.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;

const PROGRAMS: [&str; 2] = ["osa-send", "osa-listen"];

/// A command line for Windows, which splits it at spaces that are not in quotes.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn command_line(program: &str, options: &[&str]) -> Result<String> {
    let mut line = format!("\"{program}\"");
    for option in options {
        if option.contains('"') || option.ends_with('\\') {
            return Err(format!("{option:?} cannot be used here").into());
        }
        if option.is_empty() || option.contains(char::is_whitespace) {
            line += &format!(" \"{option}\"");
        } else {
            line += &format!(" {option}");
        }
    }
    Ok(line)
}

/// Returns which program it is, and where. Only a name means the one next to this one.
#[cfg_attr(not(windows), allow(dead_code))]
fn find(program: &str) -> Result<(&'static str, PathBuf)> {
    let given = Path::new(program);
    let file = given.file_name().unwrap_or_default();
    let name = known(&file.to_string_lossy())?;
    let path = if given.components().count() > 1 {
        std::path::absolute(given)?.with_file_name(format!("{name}.exe"))
    } else {
        std::env::current_exe()?.with_file_name(format!("{name}.exe"))
    };
    if !path.is_file() {
        return Err(format!("{} is not there. {}", path.display(), elsewhere(name)).into());
    }
    Ok((name, path))
}

fn elsewhere(name: &str) -> String {
    format!(
        "If the right one is in another folder, give its full path: \
         osa autostart \"C:\\folder\\{name}.exe\" and its options"
    )
}

/// Asks the program whether it would start with these options. After a restart, nobody
/// may be there to see that it did not.
#[cfg_attr(not(windows), allow(dead_code))]
fn try_out(name: &str, path: &Path, options: &[&str]) -> Result<()> {
    let output = Command::new(path)
        // First, or else an option without its value would take this for it.
        .arg("--check-options")
        .args(options)
        .output()
        .map_err(|err| format!("{} does not start: {err}", path.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let problem = text.lines().next().unwrap_or_default();
    let problem = problem.strip_prefix("error: ").unwrap_or(problem);
    let mut text = format!("{name} would not start like this: {problem}");
    if problem.contains("built without") {
        text += &format!(".\n{}", elsewhere(name));
    }
    Err(text.into())
}

fn known(program: &str) -> Result<&'static str> {
    let name = program.to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let found = PROGRAMS.into_iter().find(|known| *known == name);
    found.ok_or_else(|| {
        let programs = PROGRAMS.join(" or ");
        format!("only {programs} can start with Windows, not {program:?}").into()
    })
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::io::ErrorKind;
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn entry(program: &str) -> String {
        format!("OpenStage Audio {program}")
    }

    /// The command lines of the programs that start with Windows.
    pub fn list() -> Result<Vec<(&'static str, String)>> {
        let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
        let line = |program| Some((program, run.get_value(entry(program)).ok()?));
        Ok(PROGRAMS.into_iter().filter_map(line).collect())
    }

    /// Starts a command line with Windows, or stops doing that.
    pub fn set(program: &str, line: Option<&str>) -> Result<()> {
        let program = known(program)?;
        let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
        match line {
            Some(line) => run.set_value(entry(program), &line)?,
            None => match run.delete_value(entry(program)) {
                Err(err) if err.kind() != ErrorKind::NotFound => return Err(err.into()),
                _ => {}
            },
        }
        Ok(())
    }

    /// Returns the command line that Windows will use.
    pub fn on(program: &str, options: &[&str]) -> Result<String> {
        let (program, path) = find(program)?;
        try_out(program, &path, options)?;
        let line = command_line(&path.to_string_lossy(), options)?;
        set(program, Some(&line))?;
        Ok(line)
    }

    pub fn off() -> Result<()> {
        PROGRAMS
            .into_iter()
            .try_for_each(|program| set(program, None))
    }
}

#[cfg(windows)]
pub use system::{list, off, on, set};

#[cfg(not(windows))]
const ONLY_WINDOWS: &str = "this only works on Windows";

#[cfg(not(windows))]
pub fn list() -> Result<Vec<(&'static str, String)>> {
    Err(ONLY_WINDOWS.into())
}

#[cfg(not(windows))]
pub fn set(program: &str, _: Option<&str>) -> Result<()> {
    known(program)?;
    Err(ONLY_WINDOWS.into())
}

#[cfg(not(windows))]
pub fn off() -> Result<()> {
    Err(ONLY_WINDOWS.into())
}

#[cfg(not(windows))]
pub fn on(program: &str, _: &[&str]) -> Result<String> {
    known(program)?;
    Err(ONLY_WINDOWS.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_keep_options_together() {
        let line = command_line(r"C:\My OSA\osa-send.exe", &["--device", "wing usb", "--x"]);
        let expected = r#""C:\My OSA\osa-send.exe" --device "wing usb" --x"#;
        assert_eq!(line.unwrap(), expected);
        assert!(command_line("x", &["a\"b"]).is_err());
        assert_eq!(known("OSA-Listen.exe").unwrap(), "osa-listen");
        assert!(known("cmd").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn programs_can_be_somewhere_else() {
        let folder = std::env::temp_dir().join(format!("osa-start-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("osa-send.exe");
        let problem = find(path.to_str().unwrap()).unwrap_err().to_string();
        assert!(
            problem.contains("is not there. If the right one"),
            "{problem}"
        );
        // This test itself, which does not know the options either.
        std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        let typed = folder.join("OSA-Send");
        let (name, found) = find(typed.to_str().unwrap()).unwrap();
        assert_eq!((name, &found), ("osa-send", &path));
        let problem = try_out(name, &found, &["--nope"]).unwrap_err().to_string();
        assert!(problem.contains("would not start like this"), "{problem}");
        assert!(find(folder.join("cmd.exe").to_str().unwrap()).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
