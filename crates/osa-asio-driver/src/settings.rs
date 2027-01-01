//! The driver's settings file, which people edit by hand.

use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use osa_transport::{DEFAULT_PORT, MIX_PORT};

const TEMPLATE: &str = "\
# OpenStage Audio settings. Save this file, then reopen the audio device in your DAW.
# status.txt, in the same folder, shows how playback is going.

# What to play: \"network\" for received audio, or \"tones\" for test tones.
source = network

# Milliseconds to hold audio before playing it, from 5 to 500. A longer delay
# survives a worse network.
delay_ms = 100

# UDP port to receive on.
port = 47800

# Which computers to hear, and who hears this one, is chosen with the program osa:
# first \"osa pair\" on each computer, then \"osa connect\" on any of them.
#
# The next two lines are only for networks where the computers cannot find each
# other. To use one, remove the # and put in the other computer's address.

# Only play audio from this computer. This turns off \"osa connect\" for the inputs.
# from = 192.168.1.20

# Always send outputs 1 and 2 to this computer, which runs osa-listen.
# send_to = 192.168.1.30
";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Network,
    Tones,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub source: Source,
    pub delay_ms: u32,
    pub port: u16,
    pub from: Option<IpAddr>,
    /// Where to send the DAW's outputs.
    pub send_to: Option<SocketAddr>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            source: Source::Network,
            delay_ms: 100,
            port: DEFAULT_PORT,
            from: None,
            send_to: None,
        }
    }
}

impl Settings {
    /// Reads the settings file. Without one, the defaults apply.
    pub fn load() -> Result<Self, String> {
        let Some(path) = path() else {
            return Ok(Self::default());
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(format!("settings.txt could not be read: {err}")),
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        let mut settings = Self::default();
        // Notepad can put an invisible mark at the start of a file.
        let text = text.trim_start_matches('\u{feff}');
        for (number, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            settings
                .set(line)
                .ok_or_else(|| format!("settings.txt line {} is not valid: {line}", number + 1))?;
        }
        Ok(settings)
    }

    fn set(&mut self, line: &str) -> Option<()> {
        let (name, value) = line.split_once('=')?;
        let value = value.trim();
        match name.trim() {
            "source" => {
                self.source = match value {
                    "network" => Source::Network,
                    "tones" => Source::Tones,
                    _ => return None,
                }
            }
            "delay_ms" => {
                self.delay_ms = value.parse().ok().filter(|ms| (5..=500).contains(ms))?;
            }
            "port" => self.port = value.parse().ok().filter(|&port| port != 0)?,
            "from" => self.from = Some(value.parse().ok()?),
            "send_to" => {
                let address = value.parse().map(|ip: IpAddr| (ip, MIX_PORT).into());
                self.send_to = Some(address.or_else(|_| value.parse()).ok()?);
            }
            _ => return None,
        }
        Some(())
    }
}

pub fn path() -> Option<PathBuf> {
    Some(osa_live::folder().ok()?.join("settings.txt"))
}

/// Opens the settings file in Notepad, creating it if needed.
pub fn edit() -> std::io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_describes_the_defaults() {
        assert_eq!(Settings::parse(TEMPLATE), Ok(Settings::default()));
    }

    #[test]
    fn settings_are_read_and_mistakes_are_located() {
        let text = "\u{feff}source=tones\r\n\r\ndelay_ms = 20 # short\r\nport=5000\r\nfrom=10.0.0.2\r\nsend_to=10.0.0.3";
        let expected = Settings {
            source: Source::Tones,
            delay_ms: 20,
            port: 5000,
            from: Some("10.0.0.2".parse().unwrap()),
            send_to: Some("10.0.0.3:47801".parse().unwrap()),
        };
        assert_eq!(Settings::parse(text), Ok(expected));
        let with_port = Settings::parse("send_to = 10.0.0.3:5001").unwrap();
        assert_eq!(with_port.send_to, "10.0.0.3:5001".parse().ok());
        for bad in [
            "delay_ms = 2oo",
            "delay_ms = 501",
            "port = 0",
            "sauce = tones",
            "send_to = studio",
            "x",
        ] {
            let message = Settings::parse(&format!("\n{bad}")).unwrap_err();
            assert_eq!(message, format!("settings.txt line 2 is not valid: {bad}"));
        }
    }
}
