# OpenStage Audio (OSA)

OSA carries individual audio channels from a Behringer WING to a DAW on another
computer, over ordinary wired Ethernet:

    WING -> USB -> bridge laptop -> Ethernet -> receiver laptop -> DAW

It can also carry the DAW's stereo mix to a third computer, for streaming:

    DAW -> Ethernet -> streaming laptop -> OBS

**Status:** phases 6 and 7. OSA can capture every input channel of an audio device, send it over
a network, ask again for packets that get lost, and play what arrives through an ASIO device
that DAWs can record from. That device can send the DAW's stereo mix to another computer. OSA
has not been tried with a WING, with OBS, or for several hours.

## List your audio devices

Needs Rust 1.88 or later and, on Windows, the Visual Studio C++ build tools.

    cargo run -p osa-devices

This lists installed ASIO drivers by name. To read their channel counts too, build
with ASIO support. You need two downloads, both unpacked:

- [ASIO SDK](https://www.steinberg.net/asiosdk) from Steinberg (tested with 2.3.5)
- `libclang.dll`, from LLVM or the
  [libclang package](https://pypi.org/project/libclang/) (tested with 18.1.1)

Then run:

    ./scripts/build-asio.ps1 -LibClang <folder> -AsioSdk <folder> -Release
    ./target/asio/release/osa-devices.exe

The script also puts `osa-capture` and `osa-send` in that folder. Use those with a WING.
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

## Install the OpenStage Audio device

The driver gives a DAW 48 inputs at 48 kHz, which play the audio this computer receives.
Its 2 outputs are for the DAW's stereo mix, which can go to another computer (see below).

Build it, then install it from PowerShell running as administrator:

    cargo build --release -p osa-asio-driver
    ./scripts/install-driver.ps1 -AllowNetwork

`-AllowNetwork` adds a Windows Firewall rule for UDP port 47800, open only to computers on
the same local network. Leave it out to manage the firewall yourself.

Choose "OpenStage Audio" as the ASIO device in a 64-bit DAW, then start `osa-send` on the
other computer with this one's address (see below). Close `osa-receive` first, since only
one program can receive at a time.

The DAW's ASIO configuration button opens the settings file, where you can change:

| Setting | Default | Meaning |
|---|---|---|
| `source` | `network` | `tones` plays test tones instead: 100 Hz on input 1, 200 Hz on input 2, and so on |
| `delay_ms` | `100` | How long to hold audio before playing it, which is also about how long there is to replace lost packets, less one DAW buffer. Raise it if there are gaps |
| `port` | `47800` | UDP port to receive on |
| `from` | anyone | Only accept audio from this address |
| `send_to` | nowhere | Send outputs 1 and 2 to this address, where `osa-listen` plays them |

Reopen the audio device to apply changes. While the DAW runs, `status.txt` in the same
folder (`%LOCALAPPDATA%\OpenStage Audio`) shows lost packets, gaps and the difference between
the two computers' clocks.

When packets are lost, the driver asks the sender for them again. If the status says that
this is not working, check that both computers run the same version of OSA. If the receiving
computer is on Wi-Fi and Ethernet at the same time, turn one of them off.

To remove the driver and the firewall rule:

    ./scripts/install-driver.ps1 -Uninstall

## Send audio over a network

On the receiving computer:

    cargo run --release -p osa-receive -- --verify --no-save

It prints its address. On the sending computer, use that address:

    cargo run --release -p osa-send -- 192.168.1.20 --seconds 30

This sends a test tone on each of 48 channels. The receiver checks every sample and
reports lost packets and delays. Leave out `--no-save` to save each channel as a WAV file.

To send real audio, name the device. Any part of its name will do:

    ./target/asio/release/osa-send.exe 192.168.1.20 --device wing --host asio

Check that it says it is sending as many channels as you expect. `--host asio` keeps it from
using the device through standard Windows audio, which often offers fewer.

The device must run at 48 kHz. While it sends, `osa-send` shows the level of each channel,
glitches reported by the system, audio lost because the computer was too busy, and packets
that could not be sent. It cannot tell whether they arrive, so check the receiver too.

`osa-send` keeps a computer that is plugged in from going to sleep by itself. On battery,
Windows may do that anyway, and so can closing a laptop's lid. If the device is unplugged or
stops, `osa-send` ends with an error, and has to be started again.

If nothing arrives, allow `osa-receive` through the receiving computer's firewall. The
audio is not encrypted or authenticated, so only use a network you trust.

## Send the DAW's mix to another computer

`osa-listen` plays the mix on the computer that streams it:

    cargo build --release -p osa-listen
    ./target/release/osa-listen.exe

Its window shows that computer's address. On the computer with the DAW, add the address to the
driver's settings file, then reopen the audio device:

    send_to = 192.168.1.30

Everything that the DAW plays on outputs 1 and 2 now plays on the streaming computer. In OBS,
add an "Application Audio Capture" source and choose `osa-listen`. Keep its window open, and do
not capture the desktop audio too, or the mix is streamed twice.

If the window keeps waiting, allow the mix through the streaming computer's firewall, from
PowerShell running as administrator:

    New-NetFirewallRule -DisplayName 'OpenStage Audio mix' -Direction Inbound -Action Allow -Protocol UDP -LocalPort 47801 -RemoteAddress LocalSubnet

`osa-listen` holds audio for 200 ms to leave time for repairs, so delay the video in OBS to
match. Change that with `--delay`, and use `--device` to play somewhere other than the default
output. If the sound output is unplugged, it keeps trying until there is one again.

The mix only goes to one computer, and nothing in it goes back to the WING.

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

- [Roadmap](docs/roadmap.md)
- [Progress since the original brief](docs/progress.md)
- [OSA Protocol specification](docs/protocol.md)
- [Phase 0 discovery notes](docs/discovery.md)
