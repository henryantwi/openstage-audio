//! Lets programs of this computer use the windows of OpenStage Audio, as if somebody sat
//! in front of them. So everything in them can be looked at and tried by a script.
//!
//! Each window listens on a port that only this computer can reach. Requests have to
//! carry a token from a file that only this user can read.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use osa_live::random_id;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Result;

/// The Controller and the settings of the sound card.
pub const WINDOWS: [&str; 2] = ["controller", "soundcard"];

/// Long enough for a screenshot of a window that is hidden at first.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(20);
const READ_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_REQUEST: u64 = 64 << 10;

/// Something to do in a window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Act {
    /// Brings the window to the front, and opens one of its pages.
    Show {
        page: Option<String>,
    },
    /// Says what the window shows.
    State,
    /// Saves a picture of it as a PNG file.
    Screenshot {
        path: PathBuf,
    },
    /// Clicks on the button or field with this text, or the one at this place.
    Click {
        text: String,
    },
    ClickAt {
        x: f32,
        y: f32,
    },
    /// Types into whatever has the focus.
    Type {
        text: String,
    },
    /// Presses a key, such as `Enter`.
    Key {
        key: String,
    },
    Scroll {
        x: f32,
        y: f32,
    },
    Size {
        width: f32,
        height: f32,
    },
    Close,
}

#[derive(Serialize, Deserialize)]
struct Request {
    token: String,
    #[serde(flatten)]
    act: Act,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub ok: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl Answer {
    pub fn good(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
            data: Value::Null,
        }
    }

    pub fn bad(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            ..Self::good(message)
        }
    }
}

/// Where a window can be reached.
#[derive(Serialize, Deserialize)]
struct Door {
    port: u16,
    token: String,
    process_id: u32,
}

fn path(window: &str) -> Result<PathBuf> {
    Ok(osa_live::folder()?
        .join("running")
        .join(format!("window-{window}.json")))
}

/// What somebody wants from a window, and where the answer goes.
pub struct Visit {
    pub act: Act,
    pub answer: Sender<Answer>,
}

/// Opens the door of a window. `wake` is called when somebody comes in.
pub fn serve(window: &str, wake: impl Fn() + Send + 'static) -> Result<Receiver<Visit>> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let door = Door {
        port: listener.local_addr()?.port(),
        token: format!("{:016x}{:016x}", random_id(), random_id()),
        process_id: std::process::id(),
    };
    osa_live::write_file(&path(window)?, &serde_json::to_vec(&door)?)?;
    let (visits, received) = channel();
    std::thread::Builder::new()
        .name("osa window door".into())
        .spawn(move || {
            // One after another, as there is only one window.
            for stream in listener.incoming().flatten() {
                let _ = receive(stream, &door.token, &visits, &wake);
            }
        })?;
    Ok(received)
}

fn receive(
    mut stream: TcpStream,
    token: &str,
    visits: &Sender<Visit>,
    wake: &impl Fn(),
) -> Result<()> {
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(READ_TIMEOUT))?;
    let mut line = String::new();
    BufReader::new((&stream).take(MAX_REQUEST)).read_line(&mut line)?;
    let request: Request = serde_json::from_str(&line)?;
    if request.token != token {
        return Ok(()); // nobody else needs to know what this is
    }
    let (answer, answered) = channel();
    visits.send(Visit {
        act: request.act,
        answer,
    })?;
    wake();
    let answer = answered
        .recv_timeout(ANSWER_TIMEOUT)
        .unwrap_or_else(|_| Answer::bad("the window did not answer"));
    let text = serde_json::to_string(&answer)? + "\n";
    Ok(stream.write_all(text.as_bytes())?)
}

/// Removes the file that leads to a window, when it closes.
pub fn close(window: &str) {
    let Ok(path) = path(window) else { return };
    let door = std::fs::read(&path).ok();
    let door = door.and_then(|text| serde_json::from_slice::<Door>(&text).ok());
    if door.is_some_and(|door| door.process_id == std::process::id()) {
        let _ = std::fs::remove_file(path);
    }
}

/// Asks a window for something. None if it is not open.
pub fn ask(window: &str, act: Act) -> Result<Option<Answer>> {
    let Ok(text) = std::fs::read(path(window)?) else {
        return Ok(None);
    };
    let door: Door = serde_json::from_slice(&text)?;
    let address = (Ipv4Addr::LOCALHOST, door.port).into();
    let Ok(mut stream) = TcpStream::connect_timeout(&address, READ_TIMEOUT) else {
        return Ok(None); // it crashed, and could not remove the file
    };
    stream.set_read_timeout(Some(ANSWER_TIMEOUT + READ_TIMEOUT))?;
    let request = Request {
        token: door.token,
        act,
    };
    let text = serde_json::to_string(&request)? + "\n";
    stream.write_all(text.as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.is_empty() {
        return Ok(None); // another program has the port now
    }
    Ok(Some(serde_json::from_str(&line)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_simple_to_write() {
        let request: Request =
            serde_json::from_str(r#"{"token": "x", "do": "show", "page": "log"}"#).unwrap();
        let page = Some("log".to_owned());
        assert_eq!(request.act, Act::Show { page });
        let request: Request = serde_json::from_str(r#"{"token": "x", "do": "state"}"#).unwrap();
        assert_eq!(request.act, Act::State);
    }
}
