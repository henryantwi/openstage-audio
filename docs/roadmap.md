# Roadmap

Each phase ends with something that can be tested. There are no dates.

| Phase | Build | Done when |
|---|---|---|
| 0 | Discovery | We know which API reaches the WING, and how many channels it gives |
| 1 | USB capture | Every available WING channel is saved to its own WAV and checked |
| 2 | ASIO driver prototype | "OpenStage Audio" appears in Reaper with a different test tone on each channel |
| 3 | OSA Protocol | The packet format is specified, with test vectors and malformed-packet tests |
| 4 | Network transport | Simulated 48-channel audio crosses Ethernet and matches the original |
| 5 | Receiver engine | Audio stays continuous under simulated jitter and loss, and drift is measured |
| 6 | End to end | WING channels record in Reaper on the second laptop for several hours |
| 7 | Stereo mix out | Reaper's stereo mix plays on another computer, and OBS there streams it |
| 8 | Finding and connecting | Computers find each other, take instructions over the network, and reconnect by themselves |
| 9 | OSA Controller | A user can install OSA, patch channels on a grid and see problems, without the command line |
| 10 | Virtual soundcheck | 48 recorded channels play from the DAW back into the WING |
| 11 | Windows sound device | Ordinary Windows programs such as OBS can choose OSA directly |
| 12 | Hardening | Encrypted or authenticated audio, soak tests and more mixers |

Phase 6 waits for the equipment, so later phases can start before it is done.

## The two products

**OSA Virtual Soundcard** runs on every computer that sends or receives audio. It makes the
network look like a sound card. Phases 2 to 8, 10 and 11 build it.

**OSA Controller** is the patchbay. It shows every computer, and connects the outputs of one
to the inputs of another:

| From | To the DAW computer | To the streaming computer | To the WING |
|---|---|---|---|
| WING channels 1-48 | yes | | |
| DAW mix, stereo | | yes | |
| DAW playback 1-48 | | | for a soundcheck |

It has to follow these rules:

- **It only gives instructions.** Audio goes straight from computer to computer, so closing
  the Controller never stops it.
- **Connections are remembered.** After a restart, each computer connects again as before.
- **It runs anywhere.** Any computer on the network can open it.
- **Setups can be saved**, such as "Live show" and "Virtual soundcheck".
- **It protects the console.** It asks before it sends anything to the WING, because a wrong
  click could reach the loudspeakers during a show.

Whoever can give instructions can change a show. So computers that share a system code only
accept them from each other, and a computer can be locked during a show.

## Releases on GitHub, later

GitHub should test every change, and build the installer for each new version. People then get it
from the Releases page, and do not have to build it. This can happen between any two phases. It
needs:

- **Tests that run on GitHub's computers.** Those may have no sound output, so some tests have to
  be left out there.
- **The ASIO SDK during the build**, in a way that its terms allow.
- **A licence for the installer.** It contains code of the ASIO SDK, so it can only be given to
  others under the GPLv3, or after signing Steinberg's agreement. The source code stays MIT or
  Apache 2.0.
- **A signature, if possible.** Without one, Windows warns everybody who downloads it.

## Known difficulties

- **The Windows sound device needs a signed driver.** Windows only loads such a driver if
  Microsoft has signed it, which takes a paid certificate. Until then, a small program plays
  the mix on the streaming computer.
- **Every computer has its own clock.** One sender at a time can be followed. Mixing audio
  from several at once needs more work.
- **Dante devices cannot connect.** Dante is a private protocol.

## Changes from the original brief

- **The virtual device starts in phase 2, not phase 6.** It is the least certain
  part, and off-the-shelf virtual devices may not offer 48 channels.
- **Clock drift is part of the first end-to-end version.** Two devices set to 48 kHz
  never run at exactly the same speed. At a 50 ppm difference, a 10 ms buffer is used
  up in about 3 minutes.
- **The stereo mix comes before the desktop app.** The broadcast mix is made in the DAW, so
  it needs a way out. It also gives the Controller a second connection to manage.

Phases 2 to 5 use a simulated source, so they do not need the WING.
