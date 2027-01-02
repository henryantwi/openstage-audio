//! Saves how a system is set up, such as for a Sunday service, and brings that back.

use std::io::ErrorKind;
use std::path::PathBuf;

use osa_control::MAX_PATCH;
use osa_protocol::{SILENT, label_is_valid, name_is_valid};
use serde::{Deserialize, Serialize};

use crate::{Change, Id, Result, View};

const VERSION: u32 = 1;
/// The longest name of a setup, in characters.
const MAX_NAME: usize = 60;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    version: u32,
    pub name: String,
    pub connections: Vec<SavedConnection>,
    pub channel_names: Vec<SavedNames>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedConnection {
    pub destination: Id,
    /// What it was called, for people.
    pub destination_name: String,
    pub source: Option<Id>,
    #[serde(default)]
    pub source_name: Option<String>,
    /// As in a `Destination`.
    #[serde(default)]
    pub patch: Vec<u16>,
    #[serde(default)]
    pub delay_ms: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedNames {
    pub source: Id,
    pub source_name: String,
    pub names: Vec<String>,
}

/// What it takes to bring back a setup.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub changes: Vec<Change>,
    /// What cannot be changed now, and why.
    pub problems: Vec<String>,
}

fn folder() -> Result<PathBuf> {
    Ok(osa_live::folder()?.join("setups"))
}

/// Setups are files with the same name, so it must be one that Windows allows.
fn check_name(name: &str) -> Result<&str> {
    let name = name.trim();
    let allowed = |c: char| c.is_alphanumeric() || " -_.,()&'+".contains(c);
    let valid = !name.is_empty()
        && name.chars().count() <= MAX_NAME
        && name.chars().all(allowed)
        && !name.starts_with('.')
        && !name.ends_with('.');
    if !valid {
        return Err(format!(
            "a setup's name has 1 to {MAX_NAME} letters, digits and spaces, but no / or other signs"
        )
        .into());
    }
    // Windows keeps these for devices, whatever follows the dot.
    let first = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|start| {
        let rest = first.strip_prefix(start);
        rest.is_some_and(|rest| rest.chars().count() == 1)
    });
    if numbered || ["CON", "PRN", "AUX", "NUL"].contains(&first.as_str()) {
        return Err(format!("Windows does not allow the name {name}").into());
    }
    Ok(name)
}

fn path(name: &str) -> Result<PathBuf> {
    Ok(folder()?.join(format!("{}.json", check_name(name)?)))
}

impl Setup {
    /// Takes down how everything is connected now.
    pub fn capture(name: &str, view: &View) -> Result<Self> {
        let name = check_name(name)?.to_owned();
        let there = view.destinations.iter().filter(|d| d.online || d.closed);
        let connections = there.map(|destination| SavedConnection {
            destination: destination.id,
            destination_name: destination.name.clone(),
            source: destination.source,
            source_name: destination.source_name.clone(),
            patch: destination.patch.clone(),
            delay_ms: destination
                .delay_ms
                .filter(|_| destination.delay_can_be_changed),
        });
        let named = view
            .sources
            .iter()
            .filter(|source| source.can_be_named && source.online);
        let channel_names = named.map(|source| SavedNames {
            source: source.id,
            source_name: source.name.clone(),
            names: source.channel_names.clone(),
        });
        Ok(Self {
            version: VERSION,
            name,
            connections: connections.collect(),
            channel_names: channel_names.collect(),
        })
    }

    pub fn save(&self) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        Ok(osa_live::write_file(&path(&self.name)?, text.as_bytes())?)
    }

    pub fn load(name: &str) -> Result<Self> {
        let text = match std::fs::read_to_string(path(name)?) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(format!("there is no setup called {name}").into());
            }
            text => text?,
        };
        let damaged = || format!("the setup {name} is damaged or from a newer version");
        let setup: Self = serde_json::from_str(&text).map_err(|_| damaged())?;
        let names = setup.channel_names.iter().flat_map(|names| &names.names);
        let valid = setup.version == VERSION
            && names.into_iter().all(|name| label_is_valid(name))
            && setup.connections.iter().all(|connection| {
                connection.patch.len() <= MAX_PATCH
                    && name_is_valid(connection.source_name.as_deref().unwrap_or_default())
            });
        if valid {
            Ok(setup)
        } else {
            Err(damaged().into())
        }
    }

    pub fn delete(name: &str) -> Result<()> {
        match std::fs::remove_file(path(name)?) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                Err(format!("there is no setup called {name}").into())
            }
            result => Ok(result?),
        }
    }

    /// The names of all setups, in order.
    pub fn list() -> Result<Vec<String>> {
        let files = match std::fs::read_dir(folder()?) {
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            files => files?,
        };
        let mut names = Vec::new();
        for file in files {
            let name = file?.file_name();
            let name = name.to_str().and_then(|name| name.strip_suffix(".json"));
            names.extend(
                name.filter(|name| check_name(name).is_ok())
                    .map(str::to_owned),
            );
        }
        names.sort_by_key(|name| name.to_lowercase());
        Ok(names)
    }

    /// Finds out what has to be changed. What is right already is left alone, so that the
    /// audio of it goes on.
    pub fn plan(&self, view: &View) -> Plan {
        let mut plan = Plan::default();
        for saved in &self.connections {
            let name = &saved.destination_name;
            let now = view.destination(saved.destination);
            let Some(now) = now.filter(|d| d.online || d.closed) else {
                plan.problems.push(format!("{name} is not running"));
                continue;
            };
            let patch_differs = now.patch != saved.patch;
            let needs_change = now.source != saved.source || patch_differs;
            if needs_change && now.locked {
                plan.problems.push(format!("{} is locked", now.name));
                continue;
            }
            if patch_differs && !now.can_be_patched {
                let problem = "runs an older version, which cannot patch channels";
                plan.problems.push(format!("{} {problem}", now.name));
                continue;
            }
            if needs_change {
                plan.changes.push(Change::Connect {
                    destination: saved.destination,
                    source: saved.source,
                    source_name: saved.source_name.clone(),
                    patch: saved
                        .patch
                        .iter()
                        .map(|&ch| ch.checked_sub(1).unwrap_or(SILENT))
                        .collect(),
                });
            }
            if let Some(delay_ms) = saved.delay_ms
                && now.delay_can_be_changed
                && now.delay_ms != Some(delay_ms)
            {
                plan.changes.push(Change::Delay {
                    destination: saved.destination,
                    delay_ms,
                });
            }
        }
        for saved in &self.channel_names {
            let now = view.source(saved.source).filter(|source| source.online);
            let Some(now) = now else {
                if !saved.names.is_empty() {
                    plan.problems
                        .push(format!("{} is not running", saved.source_name));
                }
                continue;
            };
            if now.channel_names != saved.names {
                let mut names = saved.names.clone();
                // Those that had no name then lose the one they have now.
                names.resize(names.len().max(now.channel_names.len()), String::new());
                plan.changes.extend(Change::names(saved.source, 0, names));
            }
        }
        plan
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_as_files() {
        for good in ["Sunday service", "Léa's gig (2)", "A & B", "communion"] {
            assert!(check_name(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            " ",
            "a/b",
            r"..\x",
            ".hidden",
            "a.",
            "CON",
            "con.old",
            "lpt1",
            "a:b",
            "x\ny",
            &"a".repeat(61),
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }
}
