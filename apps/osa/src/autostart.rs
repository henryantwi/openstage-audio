//! Starts programs with Windows, for the person who is logged in.

use crate::Result;

const PROGRAMS: [&str; 2] = ["osa-send", "osa-listen"];

/// A command line for Windows, which splits it at spaces that are not in quotes.
#[cfg_attr(not(windows), allow(dead_code))]
fn command_line(program: &str, options: &[&str]) -> Result<String> {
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

    pub fn show() -> Result<()> {
        let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
        let mut any = false;
        for program in PROGRAMS {
            if let Ok(line) = run.get_value::<String, _>(entry(program)) {
                println!("Starts with Windows: {line}");
                any = true;
            }
        }
        if !any {
            println!("Nothing of OpenStage Audio starts with Windows.");
        }
        Ok(())
    }

    pub fn on(program: &str, options: &[&str]) -> Result<()> {
        let program = known(program)?;
        let path = std::env::current_exe()?.with_file_name(format!("{program}.exe"));
        if !path.exists() {
            return Err(format!("{} is not there", path.display()).into());
        }
        let line = command_line(&path.to_string_lossy(), options)?;
        let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
        run.set_value(entry(program), &line)?;
        println!(
            "This starts when you log in to Windows:\n  {line}\n\
             Do not move that file. To stop it, run \"osa autostart off\"."
        );
        Ok(())
    }

    pub fn off() -> Result<()> {
        let (run, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
        for program in PROGRAMS {
            match run.delete_value(entry(program)) {
                Err(err) if err.kind() != ErrorKind::NotFound => return Err(err.into()),
                _ => {}
            }
        }
        println!("Nothing of OpenStage Audio starts with Windows any more.");
        Ok(())
    }
}

#[cfg(windows)]
pub use system::{off, on, show};

#[cfg(not(windows))]
const ONLY_WINDOWS: &str = "this only works on Windows";

#[cfg(not(windows))]
pub fn show() -> Result<()> {
    Err(ONLY_WINDOWS.into())
}

#[cfg(not(windows))]
pub fn off() -> Result<()> {
    Err(ONLY_WINDOWS.into())
}

#[cfg(not(windows))]
pub fn on(program: &str, _: &[&str]) -> Result<()> {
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
}
