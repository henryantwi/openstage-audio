//! What is kept on disk: who this computer is, its system code and its connections.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use osa_control::{Connection, KeyState, SystemCode, Wanted};
use osa_protocol::{MAX_CHANNELS, SILENT, StreamRef, label_is_valid, name_is_valid};

/// Uses another folder, mainly for tests.
const OVERRIDE: &str = "OSA_FOLDER";
/// The version of the connection files.
const VERSION: u32 = 1;

/// Where OSA keeps its files for this user.
pub fn folder() -> io::Result<PathBuf> {
    if let Some(folder) = std::env::var_os(OVERRIDE) {
        return Ok(folder.into());
    }
    let settings = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("HOME"));
    Ok(PathBuf::from(settings.ok_or(ErrorKind::NotFound)?).join("OpenStage Audio"))
}

fn write_beside(path: &Path, content: &[u8]) -> io::Result<PathBuf> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let name = format!("{:016x}.tmp", crate::random_id());
    let temporary = path.with_file_name(name);
    let written = File::create(&temporary).and_then(|mut file| {
        file.write_all(content)?;
        file.sync_all()
    });
    match written {
        Ok(()) => Ok(temporary),
        Err(err) => {
            let _ = fs::remove_file(&temporary);
            Err(err)
        }
    }
}

/// Replaces a file, so that there is always either the old one or the new one, even
/// if the power fails.
pub fn write(path: &Path, content: &[u8]) -> io::Result<()> {
    let temporary = write_beside(path, content)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

/// Writes a file unless it exists, and then leaves it alone.
pub(crate) fn write_new(path: &Path, content: &[u8]) -> io::Result<()> {
    let temporary = write_beside(path, content)?;
    // Unlike renaming, this never replaces anything.
    let result = match fs::hard_link(&temporary, path) {
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
        // Some file systems have no links.
        Err(_) if !path.exists() => fs::copy(&temporary, path).map(drop),
        result => result,
    };
    let _ = fs::remove_file(&temporary);
    result
}

/// Splits `name = value` lines, and leaves out comments.
pub(crate) fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let text = text.trim_start_matches('\u{feff}');
    let lines = text.lines().filter(|line| !line.starts_with('#'));
    lines.filter_map(|line| {
        let (name, value) = line.split_once('=')?;
        Some((name.trim(), value.trim()))
    })
}

/// What people call this computer, and whether its connections may be changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Computer {
    pub name: String,
    pub locked: bool,
}

impl Computer {
    fn path() -> io::Result<PathBuf> {
        Ok(folder()?.join("computer.txt"))
    }

    /// Without a file, this is the name that Windows uses.
    pub fn load() -> io::Result<Self> {
        let name = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME"));
        let name = name.ok().filter(|name| name_is_valid(name));
        let mut computer = Self {
            name: name.unwrap_or_else(|| "computer".into()),
            locked: false,
        };
        let text = match fs::read_to_string(Self::path()?) {
            Ok(text) => text,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(computer),
            Err(err) => return Err(err),
        };
        for (name, value) in lines(&text) {
            match name {
                "name" if name_is_valid(value) && !value.is_empty() => {
                    computer.name = value.to_owned();
                }
                "locked" => computer.locked = value == "yes",
                _ => {}
            }
        }
        Ok(computer)
    }

    /// Changes one thing, and leaves the rest as it is in the file.
    pub fn change(work: impl FnOnce(&mut Self)) -> io::Result<()> {
        let mut computer = Self::load()?;
        work(&mut computer);
        computer.save()
    }

    pub fn save(&self) -> io::Result<()> {
        let locked = if self.locked { "yes" } else { "no" };
        let text = format!("name = {}\nlocked = {locked}\n", self.name);
        write(&Self::path()?, text.as_bytes())
    }
}

pub(crate) fn code_path() -> io::Result<PathBuf> {
    Ok(folder()?.join("system-code.bin"))
}

/// Makes a code that nobody can guess.
pub fn new_code() -> SystemCode {
    let numbers = [crate::random_id(), crate::random_id()];
    let bytes: Vec<u8> = numbers
        .iter()
        .flat_map(|number| number.to_be_bytes())
        .collect();
    SystemCode::from_bytes(std::array::from_fn(|index| bytes[index]))
}

/// Returns None if this computer was never given a code.
pub fn load_code() -> io::Result<Option<SystemCode>> {
    let sealed = match fs::read(code_path()?) {
        Ok(sealed) => sealed,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let damaged = || io::Error::new(ErrorKind::InvalidData, "system-code.bin is damaged");
    let code = crate::secret::open(&sealed)?;
    let code = code.try_into().map_err(|_| damaged())?;
    Ok(Some(SystemCode::from_bytes(code)))
}

pub fn save_code(code: &SystemCode) -> io::Result<()> {
    write(&code_path()?, &crate::secret::seal(code.bytes())?)
}

pub(crate) fn key_state() -> KeyState {
    match load_code() {
        Ok(Some(code)) => KeyState::Ready(code.key()),
        Ok(None) => KeyState::Missing,
        Err(_) => KeyState::Unreadable,
    }
}

fn connection_path(sink_id: u16) -> io::Result<PathBuf> {
    Ok(folder()?.join(format!("connection-{sink_id}.txt")))
}

/// Without a file, nothing is connected.
pub fn load_connection(sink_id: u16) -> io::Result<Connection> {
    match fs::read_to_string(connection_path(sink_id)?) {
        Ok(text) => parse_connection(&text).ok_or_else(|| {
            let file = format!("connection-{sink_id}.txt is damaged or from a newer version");
            io::Error::new(ErrorKind::InvalidData, file)
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Connection::default()),
        Err(err) => Err(err),
    }
}

fn parse_connection(text: &str) -> Option<Connection> {
    let mut connection = Connection::default();
    let (mut version, mut revision) = (None, None);
    let (mut stream, mut name, mut address) = (None, String::new(), None);
    for (key, value) in lines(text) {
        match key {
            "version" => version = Some(value.parse::<u32>().ok()?),
            "revision" => revision = Some(value.parse().ok()?),
            "source" => {
                let (device, id) = value.split_once(':')?;
                let device_id = u64::from_str_radix(device, 16).ok()?;
                let stream_id = id.parse().ok()?;
                stream = Some(StreamRef {
                    device_id,
                    stream_id,
                });
            }
            "source_name" if name_is_valid(value) => name = value.to_owned(),
            // Only a shortcut, so a mistake does not matter.
            "last_address" => address = value.parse().ok(),
            "patch" => connection.patch = parse_patch(value)?,
            // A newer version would say so with its number.
            _ => {}
        }
    }
    if version? != VERSION {
        return None;
    }
    connection.revision = revision?;
    connection.wanted = stream.map(|stream| Wanted {
        stream,
        name,
        address,
    });
    Some(connection)
}

/// Channels are counted from 1 here, as people do, and 0 is silence.
fn parse_patch(text: &str) -> Option<Vec<u16>> {
    let channel = |text: &str| match text.parse::<u16>().ok()? {
        0 => Some(SILENT),
        number => Some(number - 1),
    };
    text.split_whitespace().map(channel).collect()
}

fn describe_connection(connection: &Connection) -> String {
    let mut text = format!(
        "# What this destination plays. Change it with: osa connect\n\
         version = {VERSION}\nrevision = {}\n",
        connection.revision
    );
    if let Some(wanted) = &connection.wanted {
        let StreamRef {
            device_id,
            stream_id,
        } = wanted.stream;
        // Writing to a string cannot fail.
        let _ = writeln!(text, "source = {device_id:016x}:{stream_id}");
        let _ = writeln!(text, "source_name = {}", wanted.name);
        if let Some(address) = wanted.address {
            let _ = writeln!(text, "last_address = {address}");
        }
    }
    if !connection.patch.is_empty() {
        let patch = crate::report::readable_patch(&connection.patch);
        let patch: Vec<_> = patch.iter().map(u16::to_string).collect();
        let _ = writeln!(
            text,
            "# For each channel, the channel of the source that it plays, or 0 for silence\n\
             patch = {}",
            patch.join(" ")
        );
    }
    text
}

pub fn save_connection(sink_id: u16, connection: &Connection) -> io::Result<()> {
    let path = connection_path(sink_id)?;
    // Keep what cannot be read, in case somebody can still use it.
    if load_connection(sink_id).is_err() && path.exists() {
        let _ = fs::copy(&path, path.with_extension("bad"));
    }
    write(&path, describe_connection(connection).as_bytes())
}

pub(crate) fn labels_path(stream_id: u16) -> io::Result<PathBuf> {
    Ok(folder()?.join(format!("channels-{stream_id}.txt")))
}

/// What people call the channels of a stream of this computer. Those at the end that have
/// no name are left out.
pub fn load_labels(stream_id: u16) -> io::Result<Vec<String>> {
    let text = match fs::read_to_string(labels_path(stream_id)?) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    Ok(parse_labels(&text))
}

fn parse_labels(text: &str) -> Vec<String> {
    let mut labels = Vec::new();
    for (channel, label) in lines(text) {
        let channel = channel.parse().unwrap_or(0);
        if (1..=usize::from(MAX_CHANNELS)).contains(&channel) && label_is_valid(label) {
            labels.resize(labels.len().max(channel), String::new());
            labels[channel - 1] = label.to_owned();
        }
    }
    labels
}

pub fn save_labels(stream_id: u16, labels: &[String]) -> io::Result<()> {
    let mut text = String::from("# What the channels are called\n");
    for (index, label) in labels.iter().enumerate() {
        if !label.is_empty() {
            let _ = writeln!(text, "{} = {label}", index + 1);
        }
    }
    write(&labels_path(stream_id)?, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_survive_being_saved() {
        let connection = Connection {
            revision: 7,
            wanted: Some(Wanted {
                stream: StreamRef {
                    device_id: 0x3F9A,
                    stream_id: 1,
                },
                name: "Stage #2 = left".into(),
                address: "192.168.1.20:47802".parse().ok(),
            }),
            patch: vec![4, SILENT, 0],
        };
        let text = describe_connection(&connection);
        assert_eq!(parse_connection(&text), Some(connection));
        let empty = Connection {
            revision: 3,
            wanted: None,
            patch: Vec::new(),
        };
        assert_eq!(parse_connection(&describe_connection(&empty)), Some(empty));
    }

    #[test]
    fn channel_names_are_read_however_they_were_written() {
        let text = "3 = Kick = loud\n# 1 = no\n1=Vocal\nx = y\n2000 = far\n0 = zero\n";
        assert_eq!(parse_labels(text), ["Vocal", "", "Kick = loud"]);
    }

    #[test]
    fn damaged_connections_are_not_guessed_at() {
        for text in [
            "",
            "version = 2\nrevision = 1\n",
            "version = 1\n",
            "version = 1\nrevision = 1\nsource = 12",
            "version = 1\nrevision = 1\nsource = xyz:0",
            "revision = 1\nsource = 12:0",
            "version = 1\nrevision = 1\npatch = 1 x",
        ] {
            assert_eq!(parse_connection(text), None, "{text:?}");
        }
    }

    #[test]
    fn files_are_replaced_whole_and_new_ones_replace_nothing() {
        let folder = std::env::temp_dir().join(format!("osa-store-{:x}", crate::random_id()));
        let file = folder.join("a.txt");
        write_new(&file, b"first").unwrap();
        write_new(&file, b"second").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"first");
        write(&file, b"third").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"third");
        assert_eq!(
            fs::read_dir(&folder).unwrap().count(),
            1,
            "nothing left over"
        );
        fs::remove_dir_all(&folder).unwrap();
    }
}
