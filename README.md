# OpenStage Audio (OSA)

OSA carries individual audio channels from a Behringer WING to a DAW on another
computer, over ordinary wired Ethernet:

    WING -> USB -> bridge laptop -> Ethernet -> receiver laptop -> DAW

It can also carry the DAW's stereo mix to a third computer, for streaming:

    DAW -> Ethernet -> streaming laptop -> OBS

The computers find each other, remember who plays what, and connect again by themselves after
a restart. [How it works](docs/architecture/README.md) shows this in pictures, with example setups.

**Status:** phase 9. OSA can capture every input channel of an audio device, send it over a
network, ask again for packets that get lost, and play what arrives through an ASIO device that
DAWs can record from. That device can send the DAW's stereo mix to another computer. Two laptops
have done all of this over Wi-Fi. OSA has not been tried with a WING, with OBS, or for several
hours.

![The patch page of the OSA Controller](docs/images/patch.png)

## The programs

| Program | What it is for |
|---|---|
| **OSA Controller** | Connects the computers, patches channels on a grid, names them, saves setups, and shows problems. It only gives instructions, so closing it never stops the audio |
| **OSA Virtual Soundcard** | The "OpenStage Audio" device of a DAW, with 48 inputs and a stereo mix out, and a window for its settings |
| `osa-send` | Sends a console or another audio device. The Controller starts and stops it |
| `osa-listen` | Plays the mix, so OBS can stream it. The Controller starts and stops it too |
| `osa` | Does everything from a command line, also as JSON for scripts |

One installer sets up all of them. The [installation guide](docs/install.md) goes through it step
by step. To build the installer yourself, see [below](#build-the-installer).

## Build the installer

Needs Rust 1.95 or later and the Visual Studio C++ build tools, and the two downloads that are
listed in the next section.

    ./scripts/build-installer.ps1 -LibClang <folder> -AsioSdk <folder>

This makes `dist/OpenStage Audio Setup.exe`. It is not signed, so Windows warns about it on other
computers. Read [the licence notes](#licence) before you give it to others.

To try the windows without any equipment, start three pretend computers that play test tones, and
then open the Controller for one of them:

    cargo run -p osa-desk --example practice -- practice

    $env:OSA_TEST_NETWORK = "47990"; $env:OSA_FOLDER = "$PWD\practice\Studio"
    cargo run -p osa-desktop --bin osa-controller

## List your audio devices

Everything but the windows and the installer builds with Rust 1.88. On Windows, it also needs the
Visual Studio C++ build tools.

    cargo run -p osa-devices

This lists installed ASIO drivers by name. To read their channel counts too, build
with ASIO support. You need two downloads, both unpacked:

- [ASIO SDK](https://www.steinberg.net/asiosdk) from Steinberg (tested with 2.3.5)
- `libclang.dll`, from LLVM or the
  [libclang package](https://pypi.org/project/libclang/) (tested with 18.1.1)

Then run this in PowerShell. If it says that running scripts is disabled, put
`powershell -ExecutionPolicy Bypass -File` in front of this and the other scripts here.

    ./scripts/build-asio.ps1 -LibClang <folder> -AsioSdk <folder> -Release
    ./target/asio/release/osa-devices.exe

The script also puts `osa-capture`, `osa-send` and `osa` in that folder. Use those with a WING.
The ones that `cargo run` builds have no ASIO support, so they may only see a few of its
channels.

## Record every channel

    ./target/asio/release/osa-capture.exe --device wing --host asio

This makes a new folder under `recordings/` with one WAV file per channel, and shows
live levels until you press Ctrl+C. It then reports dropped audio and glitches.
48 channels of 32-bit audio take about 33 GB per hour.

To try it without a console, record 48 simulated channels, each with its own tone:

    cargo run --release -p osa-capture -- --simulate 48 --seconds 10

Add `--help` for all options.

If the linker reports `LNK1104: cannot open file`, the folder path is probably too
long for Windows. Move the project somewhere shorter, such as `C:\dev\osa`.

## Install the OpenStage Audio device by hand

The installer does this for you. This is for trying a driver that you just built.

The driver gives a DAW 48 inputs at 48 kHz, which play the audio this computer receives.
Its 2 outputs are for the DAW's stereo mix, which can go to another computer (see below).

Build it, then install it from PowerShell running as administrator:

    cargo build --release -p osa-asio-driver
    ./scripts/install-driver.ps1 -AllowNetwork

`-AllowNetwork` adds a Windows Firewall rule for UDP ports 47800 to 47803, open only to
computers on the same local network. Leave it out to manage the firewall yourself.

Choose "OpenStage Audio" as the ASIO device in a 64-bit DAW, then connect it to the computer
with the console in the Controller. Close `osa-receive` first, since only one program can use a port
at a time.

The DAW's ASIO configuration button opens the window with its settings, or the settings file if
the window is not installed. The file has these:

| Setting | Default | Meaning |
|---|---|---|
| `source` | `network` | `tones` plays test tones instead: 100 Hz on input 1, 200 Hz on input 2, and so on |
| `delay_ms` | `100` | How long to hold audio before playing it, which is also about how long there is to replace lost packets, less one DAW buffer. Raise it if there are gaps |
| `port` | `47800` | UDP port to receive on |
| `from` | as connected | Only play audio from this address, and ignore `osa connect` for the inputs |
| `send_to` | as connected | Always send outputs 1 and 2 to this address as well |

The delay can change while it plays. Reopen the audio device to apply other changes. While the
DAW runs, `status.txt` in the same folder (`%LOCALAPPDATA%\OpenStage Audio`) shows who it is
connected to, lost packets, gaps and the difference between the two computers' clocks.

When packets are lost, the driver asks the sender for them again. If the status says that
this is not working, check that both computers run the same version of OSA. If the receiving
computer is on Wi-Fi and Ethernet at the same time, turn one of them off.

To remove the driver and the firewall rule:

    ./scripts/install-driver.ps1 -Uninstall

## From the command line

The Controller can do all of this with a few clicks. This is for scripts, and for computers
without a screen.

Build the tool, and the program that plays the mix on the streaming computer:

    cargo build --release -p osa -p osa-listen

They are in `target/release`. To use `osa` by its name alone, as below, run this first in each
PowerShell window:

    $env:Path += ";$PWD\target\release"

On the computer with the console, use `target\asio\release` in that line instead.

**1. Let them through the firewall.** On every computer that does not have the driver, run
this from PowerShell as administrator. `-Remove` undoes it.

    ./scripts/allow-network.ps1

**2. Give them the same system code.** On the first computer, `osa pair` makes one. On the
others, it asks you to type it in. Computers with another code, or none, are refused when they
ask for audio or try to change anything.

    osa pair

**3. Start the programs.** On the computer with the console:

    ./target/asio/release/osa-send.exe --device wing --host asio

Open the DAW on the second computer. On the streaming computer, open
`target/release/osa-listen.exe`.

**4. Connect them**, from any of the computers. It lists what there is and asks what to play
where:

    osa connect

With computers named `Stage`, `Studio` and `Stream`, these do the same:

    osa connect stage/console studio/inputs
    osa connect studio/mix stream/speakers

That is only needed once. Each computer remembers what it plays, and asks for it again after a
restart, a pulled cable or a new address. `osa` itself does not have to stay open.

More that it can do:

| Command | What it does |
|---|---|
| `osa list` | Shows every computer, what it offers and who hears whom |
| `osa status` | Shows how well the audio arrives, and what is wrong |
| `osa disconnect` | Makes a computer play nothing |
| `osa patch studio 1=5 3-8=17-22` | Patches single channels: input 1 plays channel 5, and inputs 3 to 8 play channels 17 to 22. `osa patch studio` shows all of them |
| `osa label stage 1 Kick Snare` | Names channels, here 1 and 2 |
| `osa setup save "Sunday service"` | Saves how everything is connected. `osa setup apply "Sunday service"` brings it back |
| `osa delay studio 200` | Changes how long a computer waits for late audio |
| `osa name Stage` | Changes what the others call this computer |
| `osa lock` | Stops everyone from changing this computer by accident, for example during a show. `osa unlock` allows it again |
| `osa logs` | Shows what happened on this computer |
| `osa check` | Looks for problems with the network and the firewall |
| `osa autostart osa-send --device wing --host asio` | Starts a program when you sign in to Windows. It starts the one in the same folder as `osa` |
| `osa pair --new` | Replaces the system code, for example when someone should no longer have it |

With `--json`, `osa` answers with JSON. See [Logs and scripts](docs/scripting.md).

**About security.** The code proves who gives instructions, and who may receive audio. It does
not hide the audio, which is not encrypted, so only use a network you trust. A computer that
was never paired takes no instructions, but its DAW inputs and `osa-listen` play audio from
anyone on the network who sends it some. So pair every computer.

If the computers cannot find each other, run `osa check` on both. Some networks, such as guest
Wi-Fi, keep computers apart. If they can reach each other but not find each other, give
addresses by hand: `osa-send 192.168.1.20`, and `from` or `send_to` in the driver's settings.

### While it sends

Check that `osa-send` says it is sending as many channels as you expect. `--host asio` keeps it
from using the device through standard Windows audio, which often offers fewer.

The device must run at 48 kHz. `osa-send` shows the level of each channel, glitches reported by
the system, audio lost because the computer was too busy, packets that could not be sent, and
who is listening. If the device is unplugged or stops, it keeps trying until the device is back.

It keeps a computer that is plugged in from going to sleep by itself. On battery, Windows may
do that anyway, and so can closing a laptop's lid.

It sends to 4 computers at most, and to fewer when the network is too slow for that.

### The mix, in OBS

Everything that the DAW plays on outputs 1 and 2 plays on the streaming computer. In OBS, add an
"Application Audio Capture" source and choose `osa-listen`. Keep its window open, and do not
capture the desktop audio too, or the mix is streamed twice.

`osa-listen` holds audio for 200 ms to leave time for repairs, so delay the video in OBS to
match. Change that with `--delay`, and use `--device` to play somewhere other than the default
output. If the sound output is unplugged, it keeps trying until there is one again.

Nothing in the mix goes back to the WING.

## Test a network

On the receiving computer:

    cargo run --release -p osa-receive -- --verify --no-save

It prints its address. On the sending computer, use that address:

    cargo run --release -p osa-send -- 192.168.1.20 --seconds 30

This sends a test tone on each of 48 channels. The receiver checks every sample and
reports lost packets and delays. Leave out `--no-save` to save each channel as a WAV file.

## Licence

OSA is open source. You can use it under either the [MIT](LICENSE-MIT) or the
[Apache 2.0](LICENSE-APACHE) licence, whichever you prefer. Anything contributed to it is
offered under both.

Steinberg's ASIO SDK is not part of this repository and has its own terms. Programs that
`build-asio.ps1` makes contain some of its code. To give those programs to other people,
either follow the GPLv3 or sign Steinberg's licence agreement. The driver and the programs
that plain `cargo build` makes do not contain the SDK.

ASIO is a trademark of Steinberg Media Technologies GmbH.

## Documents

- [How it works](docs/architecture/README.md), with pictures and example setups
- [Installation guide](docs/install.md), for up to three computers
- [Logs and scripts](docs/scripting.md), to read what happened and to control everything
- [Roadmap](docs/roadmap.md)
- [Progress since the original brief](docs/progress.md)
- [OSA Protocol specification](docs/protocol.md)
- [Phase 0 discovery notes](docs/discovery.md)
