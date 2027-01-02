//! A diary of what happened, one event per line, for people and for other programs.
//!
//! Each line is a JSON object: when, which program, how serious, what kind of event, the
//! same in plain words, and the numbers behind it. All OSA programs of a computer write
//! to the same file, so that it tells the whole story in order. There is a file for each
//! day, and old ones are deleted.
//!
//! Writing takes a while, so nothing here may be called from an audio thread.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::OnceLock;

use chrono::{DateTime, Local, NaiveDate, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// For how many days to keep files.
const KEEP_DAYS: i64 = 30;
/// A day that is longer than this is not written down completely, to spare the disk.
const MAX_BYTES: u64 = 20 << 20;

static PROGRAM: OnceLock<String> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    /// Something to look at, which may pass by itself.
    Warning,
    /// Something does not work until somebody does something.
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Local time, with its difference from UTC.
    pub time: DateTime<Local>,
    pub program: String,
    pub level: Severity,
    /// What kind of event it is, such as `audio-gap`. These never change.
    pub event: String,
    /// The same for people.
    pub message: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

/// What people call a program.
pub fn name_of(program: &str) -> &str {
    match program {
        "driver" => "Virtual Soundcard",
        "osa-send" => "Sender",
        "osa-listen" => "Mix player",
        "controller" => "Controller",
        "soundcard" => "Soundcard settings",
        "setup" => "Installer",
        "osa" => "Command line",
        other => other,
    }
}

pub fn folder() -> io::Result<PathBuf> {
    Ok(crate::folder()?.join("logs"))
}

fn path(day: NaiveDate) -> io::Result<PathBuf> {
    Ok(folder()?.join(format!("{day}.jsonl")))
}

/// Says which program this is, and deletes old files.
pub fn open(program: &str) {
    let _ = PROGRAM.set(program.to_owned());
    let _ = delete_old();
}

fn days() -> io::Result<Vec<NaiveDate>> {
    let mut days = Vec::new();
    for file in fs::read_dir(folder()?)? {
        let name = file?.file_name();
        let day = name.to_str().and_then(|name| name.strip_suffix(".jsonl"));
        days.extend(day.and_then(|day| day.parse::<NaiveDate>().ok()));
    }
    days.sort_unstable();
    Ok(days)
}

fn delete_old() -> io::Result<()> {
    let today = Local::now().date_naive();
    for day in days()? {
        if (today - day).num_days() > KEEP_DAYS {
            fs::remove_file(path(day)?)?;
        }
    }
    Ok(())
}

/// Writes down an event. Problems with that are ignored, since audio matters more.
pub fn write(level: Severity, event: &str, message: impl Into<String>, data: Value) {
    let _ = append(&Entry {
        time: Local::now(),
        program: PROGRAM.get().map_or("osa", String::as_str).to_owned(),
        level,
        event: event.to_owned(),
        message: message.into(),
        data,
    });
}

fn append(entry: &Entry) -> io::Result<()> {
    let path = path(entry.time.date_naive())?;
    fs::create_dir_all(folder()?)?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    if file.metadata()?.len() > MAX_BYTES {
        return Ok(());
    }
    // In one piece, so that lines of several programs never mix.
    let line = serde_json::to_string(entry)? + "\n";
    file.write_all(line.as_bytes())
}

/// All events since `since`, oldest first.
pub fn read(since: DateTime<Local>) -> io::Result<Vec<Entry>> {
    Follower::new(since).read()
}

/// Reads events, and then those that are added later.
pub struct Follower {
    since: DateTime<Local>,
    /// The file that was read last, and how much of it.
    last: Option<(NaiveDate, u64)>,
}

impl Follower {
    pub fn new(since: DateTime<Local>) -> Self {
        Self { since, last: None }
    }

    /// Everything that is new, oldest first. Lines that make no sense are left out.
    pub fn read(&mut self) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        let days = match days() {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            days => days?,
        };
        for day in days {
            let begun = self.last.map_or(self.since.date_naive(), |(day, _)| day);
            if day < begun {
                continue;
            }
            let mut at = self
                .last
                .filter(|last| last.0 == day)
                .map_or(0, |last| last.1);
            let mut file = File::open(path(day)?)?;
            if file.metadata()?.len() > at {
                file.seek(SeekFrom::Start(at))?;
                let mut text = Vec::new();
                file.read_to_end(&mut text)?;
                // The rest of a line that is being written comes next time.
                let whole = text.iter().rposition(|&byte| byte == b'\n');
                text.truncate(whole.map_or(0, |end| end + 1));
                at += text.len() as u64;
                let lines = text.split(|&byte| byte == b'\n');
                entries.extend(lines.filter_map(|line| serde_json::from_slice::<Entry>(line).ok()));
            }
            self.last = Some((day, at));
        }
        entries.retain(|entry| entry.time >= self.since);
        Ok(entries)
    }
}

/// Such as `2027-01-02T20:14:03.123+00:00`.
pub(crate) fn now() -> String {
    Local::now().to_rfc3339_opts(SecondsFormat::Millis, false)
}

/// An entry on one line, for people.
impl std::fmt::Display for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mark = match self.level {
            Severity::Info => " ",
            Severity::Warning => "!",
            Severity::Error => "X",
        };
        let time = self.time.format("%Y-%m-%d %H:%M:%S");
        write!(f, "{time} {mark} {:<12} {}", self.program, self.message)
    }
}
