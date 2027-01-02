//! The ASIO driver's settings file, which people edit by hand.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use osa_transport::{DEFAULT_PORT, MIX_PORT};

/// What a new settings file says.
pub const TEMPLATE: &str = "\
# OpenStage Audio settings. OSA Virtual Soundcard changes them for you.
# After changing anything but delay_ms, reopen the audio device in your DAW.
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

/// Changes some lines of the settings file, and leaves everything else in it alone. None
/// turns a setting off.
pub fn change(changes: &[(&str, Option<String>)]) -> io::Result<()> {
    let path = path().ok_or(ErrorKind::NotFound)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => TEMPLATE.to_owned(),
        Err(err) => return Err(err),
    };
    let text = changes
        .iter()
        .fold(text, |text, (name, value)| replace(&text, name, value));
    crate::store::write(&path, text.as_bytes())
}

/// Puts a value in the line that has one, or else in one that was turned off, or else at
/// the end.
fn replace(text: &str, name: &str, value: &Option<String>) -> String {
    let is_it = |line: &str| {
        line.trim_start_matches('\u{feff}')
            .split_once('=')
            .is_some_and(|(found, _)| found.trim() == name)
    };
    let was_off = |line: &str| line.strip_prefix('#').is_some_and(is_it);
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let place = lines.iter().position(|line| is_it(line));
    let free = lines.iter().position(|line| was_off(line));
    match (value, place.or(free)) {
        (Some(value), Some(index)) => lines[index] = format!("{name} = {value}"),
        (Some(value), None) => lines.push(format!("{name} = {value}")),
        (None, _) => {
            if let Some(index) = place {
                lines[index] = format!("# {}", lines[index]);
            }
        }
    }
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    lines.join(end) + end
}

/// The settings of osa-listen, which plays a mix.
#[derive(Clone, Debug, PartialEq)]
pub struct Speakers {
    pub delay_ms: u16,
    /// Where to play, or the system's default output.
    pub device: Option<String>,
}

impl Default for Speakers {
    fn default() -> Self {
        Self {
            delay_ms: 200,
            device: None,
        }
    }
}

impl Speakers {
    pub const LEAST_DELAY_MS: u16 = 20;

    fn path() -> io::Result<PathBuf> {
        Ok(crate::folder()?.join("speakers.txt"))
    }

    /// Without a file, these are the defaults. If it cannot be read, which another program
    /// can cause for a moment, nobody knows where to play.
    pub fn load() -> io::Result<Self> {
        match std::fs::read_to_string(Self::path()?) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err),
        }
    }

    fn parse(text: &str) -> Self {
        let mut speakers = Self::default();
        for (name, value) in crate::store::lines(text) {
            match name {
                "delay_ms" => {
                    let delay = value.parse().ok();
                    let delay = delay.filter(|ms| (Self::LEAST_DELAY_MS..=500).contains(ms));
                    speakers.delay_ms = delay.unwrap_or(speakers.delay_ms);
                }
                "device" if !value.is_empty() => speakers.device = Some(value.to_owned()),
                _ => {}
            }
        }
        speakers
    }

    pub fn save(&self) -> io::Result<()> {
        let mut text = format!(
            "# How osa-listen plays. The program OSA Controller changes this.\n\
             delay_ms = {}\n",
            self.delay_ms
        );
        if let Some(device) = &self.device {
            text += &format!("device = {device}\n");
        }
        crate::store::write(&Self::path()?, text.as_bytes())
    }
}

/// How long a destination of this computer holds audio, in milliseconds.
pub fn delay_of(sink_id: u16) -> Option<u16> {
    match sink_id {
        0 => Some(Settings::load().ok()?.delay_ms as u16),
        _ => Some(Speakers::load().ok()?.delay_ms),
    }
}

pub fn save_delay(sink_id: u16, delay_ms: u16) -> io::Result<()> {
    match sink_id {
        0 => change(&[("delay_ms", Some(delay_ms.to_string()))]),
        _ => Speakers {
            delay_ms,
            ..Speakers::load()?
        }
        .save(),
    }
}

pub fn path() -> Option<PathBuf> {
    Some(crate::folder().ok()?.join("settings.txt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_describes_the_defaults() {
        assert_eq!(Settings::parse(TEMPLATE), Ok(Settings::default()));
    }

    #[test]
    fn changes_leave_the_rest_alone() {
        let text = TEMPLATE.replace('\n', "\r\n");
        let text = replace(&text, "delay_ms", &Some("35".into()));
        let text = replace(&text, "from", &Some("10.0.0.2".into()));
        let settings = Settings::parse(&text).unwrap();
        assert_eq!(settings.delay_ms, 35);
        assert_eq!(settings.from, "10.0.0.2".parse().ok());
        assert_eq!(text.lines().count(), TEMPLATE.lines().count());
        assert_eq!(text.matches("\r\n").count(), text.matches('\n').count());
        let text = replace(&text, "from", &None);
        assert_eq!(Settings::parse(&text).unwrap().from, None);
        assert!(text.contains("# from = 10.0.0.2"));
        assert_eq!(
            replace("port = 1", "delay_ms", &Some("9".into())),
            "port = 1\ndelay_ms = 9\n"
        );
        assert_eq!(Speakers::parse("delay_ms = 3\ndevice = USB").delay_ms, 200);
        assert_eq!(
            Speakers::parse("device = USB").device.as_deref(),
            Some("USB")
        );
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
