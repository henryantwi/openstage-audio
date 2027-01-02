//! Uses the windows of OpenStage Audio from the command line.

use std::path::absolute;
use std::time::Duration;

use osa_desk::programs::launch;
use osa_desk::remote::{Act, ask};

use crate::{Out, Result};

const USAGE: &str = "\
it is used like this, where \"osa soundcard\" and \"osa installer\" work the same:
  osa controller                        Open the window, or bring it to the front
  osa controller show <page>            Open a page: patch, names, computers, problems,
                                        setups, log, here
  osa controller state                  Say what it shows
  osa controller screenshot <file.png>  Save a picture of it
  osa controller click <text>           Click on the button with this text
  osa controller click <x> <y>          Click on a place
  osa controller type <text>            Type into the field that is active
  osa controller key <key>              Press a key, such as Enter
  osa controller scroll <x> <y>         Scroll by so many points
  osa controller size <width> <height>  Change its size
  osa controller close                  Close it. Audio goes on";

pub fn window(out: Out, window: &str, words: &[&str]) -> Result<()> {
    let number = |text: &str| text.parse::<f32>().map_err(|_| USAGE);
    let act = match *words {
        [] | ["show"] => Act::Show { page: None },
        ["show", page] => Act::Show {
            page: Some(page.to_owned()),
        },
        ["state"] => Act::State,
        ["screenshot", path] => Act::Screenshot {
            path: absolute(path)?,
        },
        ["click", text] => Act::Click {
            text: text.to_owned(),
        },
        ["click", x, y] => Act::ClickAt {
            x: number(x)?,
            y: number(y)?,
        },
        ["type", text] => Act::Type {
            text: text.to_owned(),
        },
        ["key", key] => Act::Key {
            key: key.to_owned(),
        },
        ["scroll", x, y] => Act::Scroll {
            x: number(x)?,
            y: number(y)?,
        },
        ["size", width, height] => Act::Size {
            width: number(width)?,
            height: number(height)?,
        },
        ["close"] => Act::Close,
        _ => return Err(USAGE.into()),
    };
    let mut answer = ask(window, act.clone())?;
    if answer.is_none() && matches!(act, Act::Show { .. }) {
        launch(&format!("osa-{window}"), &[])?;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            answer = ask(window, act.clone())?;
            if answer.is_some() {
                break;
            }
        }
    }
    let answer = answer
        .ok_or_else(|| format!("its window is not open. To open it, run \"osa {window}\""))?;
    if !answer.ok {
        return Err(answer.message.into());
    }
    if answer.data.is_null() {
        out.done(&answer.message)
    } else {
        out.data(&answer.data)
    }
}
