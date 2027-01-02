//! A diary of what happened, one event per line, for people and for other programs.
//!
//! Each line is a JSON object: when, which program, how serious, what kind of event, the
//! same in plain words, and the numbers behind it. All OSA programs of a computer write
//! to the same file, so that it tells the whole story in order. There is a file for each
//! day, and old ones are deleted.
//!
//! Writing takes a while, so nothing here may be called from an audio thread.

use std::collections::BTreeMap;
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
        // Those from the future stay, since it may be today's clock that is wrong.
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
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    if file.metadata()?.len() > MAX_BYTES {
        return Ok(());
    }
    // In one piece, so that lines of several programs never mix.
    let mut line = serde_json::to_string(entry)? + "\n";
    // After a power cut, the last line may have no end.
    if ends_within_a_line(&mut file).unwrap_or(false) {
        line.insert(0, '\n');
    }
    file.write_all(line.as_bytes())
}

fn ends_within_a_line(file: &mut File) -> io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    Ok(last != *b"\n")
}

/// All events since `since`, oldest first.
pub fn read(since: DateTime<Local>) -> io::Result<Vec<Entry>> {
    Follower::new(since).read()
}

/// Reads events, and then those that are added later.
pub struct Follower {
    since: DateTime<Local>,
    /// How much of each day's file was read. The clock can be set back, so the next event
    /// need not be in the newest one.
    read: BTreeMap<NaiveDate, u64>,
}

impl Follower {
    pub fn new(since: DateTime<Local>) -> Self {
        Self {
            since,
            read: BTreeMap::new(),
        }
    }

    /// Everything that is new, oldest first. Lines that make no sense are left out.
    pub fn read(&mut self) -> io::Result<Vec<Entry>> {
        let mut entries = Vec::new();
        let days = match days() {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            days => days?,
        };
        let first = self.since.date_naive();
        for day in days.into_iter().filter(|&day| day >= first) {
            let at = self.read.entry(day).or_default();
            let path = path(day)?;
            if fs::metadata(&path)?.len() > *at {
                let mut file = File::open(path)?;
                file.seek(SeekFrom::Start(*at))?;
                let mut text = Vec::new();
                file.read_to_end(&mut text)?;
                // The rest of a line that is being written comes next time.
                let whole = text.iter().rposition(|&byte| byte == b'\n');
                text.truncate(whole.map_or(0, |end| end + 1));
                *at += text.len() as u64;
                let lines = text.split(|&byte| byte == b'\n');
                entries.extend(lines.filter_map(|line| serde_json::from_slice::<Entry>(line).ok()));
            }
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
