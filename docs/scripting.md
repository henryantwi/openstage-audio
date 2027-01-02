# Logs and scripts

Everything that OSA shows in a window can also be read and done by a script, or by an AI
assistant. This page tells how.

The installer puts `osa` in `C:\Program Files\OpenStage Audio`. It changes the same things as the
Controller, and both can be used at the same time.

## What to run first

    osa status --json
    osa logs --problems --json

The first one watches for 3 seconds and tells how everything is, and the second what went wrong in
the last hour on this computer. `osa status 60 --json` watches for a minute, which finds gaps in the
sound that come and go. Its `system.warnings` has every problem, with a `kind` that does not change,
what it is `about`, a `text`, and an `advice`.

With `--json`, a command that changes something answers with `{"ok": true, "message": "…"}`, or with
`"ok": false` and the reason. The exit code is 0 if it worked, and 1 if not.

## Logs

Each computer has its own log, in `%LOCALAPPDATA%\OpenStage Audio\logs`. There is a file for each
day, such as `2027-01-02.jsonl`, and they are deleted after 30 days. All OSA programs of the
computer write to the same file, so it tells the whole story in order.

Each line is one event, in JSON:

```json
{"time":"2027-01-02T19:04:31.521+00:00","program":"driver","level":"warning","event":"audio-gap","message":"410 ms of audio was missing. The network stopped for 520 ms, which is longer than the waiting time of 200 ms. …","data":{"cause":"network-pause","delay_ms":200,"longest_pause_ms":520,"silent_ms":410,"packets_received":6494,"packets_late":310,"packets_missing":12,"packets_recovered":85,"jumps":0,"seconds":5}}
```

| Field | Meaning |
|---|---|
| `time` | Local time, and its difference from UTC |
| `program` | `driver`, `osa-send`, `osa-listen`, `controller`, `soundcard`, `setup` or `osa` |
| `level` | `info`; `warning` for something that may pass by itself; `error` for something that stays broken until somebody does something |
| `event` | What kind of event it is, from the list below. These names do not change |
| `message` | The same in plain words |
| `data` | The numbers behind it. Which ones depends on the event |

| Event | Meaning |
|---|---|
| `started`, `stopped` | A program, with its version |
| `device-opened`, `device-started`, `device-stopped`, `device-failed` | The audio device of a program |
| `audio-started`, `audio-stopped` | Audio from another computer |
| `audio-gap` | Audio was missing, and silence was played instead |
| `audio-skipped` | The sender lost audio before it could send it, or its device reported glitches |
| `health` | How much arrived, was late or was lost in the last minute |
| `state-changed` | How a destination is doing, such as playing, or looking for its source |
| `connection-changed` | What a destination plays, or its patch |
| `setting-changed` | A name, the lock, the waiting time, or the names of channels |
| `listener-joined`, `listener-left` | Who gets the audio of this computer |
| `change` | Somebody changed something from this computer, and whether that worked |
| `ignored-audio` | Audio arrived that nobody asked for |
| `not-saved` | Something could not be written to disk |
| `window-failed`, `not-started` | A window or program did not open |
| `installed`, `removed`, `setup-failed` | The installer |
| `firewall-closed` | The installer could not open the Windows firewall |
| `autostart` | The installer left something that still starts with Windows from its old folder |

The `cause` of an `audio-gap` is `network-pause`, `late`, `lost`, `jump` if the sender or this
computer stopped for a moment, or `busy` if no packets were lost, so that one of the two was too
slow. If it was the sender, its own log says `audio-skipped`.

`osa logs` reads them. It can look back with `--minutes`, show only `--problems`, one `--program`
or one `--event`, and go on with `--follow`.

Programs that lie behind this also keep files with how they are right now: `status.txt` of the
driver for people, and `running\<program>.json` for programs.

## Use the windows

A script can also use the windows themselves, such as to check that they show the right thing:

    osa controller show patch
    osa controller state
    osa controller screenshot patch.png
    osa controller click "Straight"
    osa controller key Ctrl+Z
    osa controller close

`osa soundcard` and `osa installer` work the same. `osa controller --help` lists everything.

Only programs of the same user on the same computer can do this. The window listens on a port that
nobody else can reach, and wants a token from a file that only this user can read.

## Try it without equipment

This starts three pretend computers that play test tones, which do not touch the real settings:

    cargo run -p osa-desk --example practice -- practice

In another window, work as one of them:

    $env:OSA_TEST_NETWORK = "47990"; $env:OSA_FOLDER = "$PWD\practice\Studio"
    osa status
