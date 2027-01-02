# OpenStage Audio: progress since the brief

**Date:** 2 January 2027

This is for the Claude chat that wrote `openstage_audio_project_brief.md` (version 0.1.0-draft,
30 December 2026). It covers what has been built since, what the tests showed, and where the
brief is now out of date.

## Where things stand

The whole path works, from one laptop to Reaper on another, with **48 channels of test tones**.
It has **not been tried with a WING yet**.

The software for capturing a real device and sending it is also built. It has only been tested
on one computer, using the laptop's microphone and a stand-in for the console: our own ASIO
driver playing test tones.

The DAW's stereo mix goes back over the network to the computer that streams. Two laptops have done
this over Wi-Fi: 8 channels one way into Reaper, and Reaper's mix the other way. The Wi-Fi of one
laptop stops for up to 3 seconds now and then, which can be heard. OBS has not been tried.

The computers find each other, and a system code keeps others out. Each one remembers what it
plays and connects again by itself.

Everything has windows now. **OSA Controller** patches any channel to any input on a grid, names
channels, saves setups, locks computers and explains problems. **OSA Virtual Soundcard** has the
settings of the ASIO device. One installer sets up everything. These have been tried on one
computer, with three pretend ones inside it. The installer has updated one laptop, which kept its
name, code and connections. Then two laptops used the new version over the 5 GHz hotspot of a phone:
48 channels of test tones into Reaper for six minutes, with 0.3 seconds of silence.

There is no deadline. The plan is to build everything, one phase at a time.

## What exists

It is a Rust workspace for Windows 11. Sending and the ASIO device are 48 kHz only.

| Part | What it does |
|---|---|
| `osa-devices` | Lists audio devices and what they report |
| `osa-capture` | Records every channel of a device to its own WAV file |
| `osa-send` | The bridge: captures a device, or makes test tones, and sends every channel to the computers connected to it |
| `osa-receive` | Test receiver: checks or saves what arrives, and reports loss and delay |
| `osa_asio.dll` | The "OpenStage Audio" ASIO device: 48 inputs, and 2 outputs for the DAW's mix, which it can send to another computer. It receives the network audio itself, so there is no separate receiver program |
| `osa-listen` | Plays the DAW's mix on the streaming computer, in a window that OBS can capture |
| `osa-controller` | The OSA Controller: a patch grid, channel names, computers, problems, saved setups and a log. It only gives instructions |
| `osa-soundcard` | The window with the settings and state of the ASIO device |
| `osa-setup` | The installer, which also updates and removes everything |
| `osa` | Does all of this from a command line, also with JSON for scripts. It can operate the windows too |
| `docs/scripting.md` | How to read the logs and control everything from a script |
| `docs/protocol.md` | The OSA Protocol version 1 (draft) specification, with test vectors |

## Phases

The phases were reordered, so **the numbers differ from the brief's**:

| Phase now | In the brief | State |
|---|---|---|
| 0 Discovery | 0 | Everything possible without the WING is done. Which API reaches it, and how many channels it gives, are still open |
| 1 USB capture | 1 | Built. Works through ASIO and standard Windows audio. Not tried with the WING |
| 2 ASIO driver prototype | Part of 6 | Done. Works in Reaper |
| 3 Protocol | 2 | Done |
| 4 Network transport | 3 | Built. Works with the sender on Wi-Fi and the receiver on Ethernet. Still needs a run with both on Ethernet |
| 5 Receiver engine | 4 | Done |
| 6 End to end, WING to Reaper | The MVP | Software built. Needs the WING and a run of several hours |
| 7 Stereo mix out | Part of 8 | Works between two laptops, from Reaper. Needs a run with OBS, without the Wi-Fi's pauses |
| 8 Finding and connecting | 6.11 | Works between two laptops. Needs a run with three |
| 9 OSA Controller | 7 | Works between two laptops, with test tones. Needs somebody else to install and use it |
| 10 Virtual soundcheck | Part of 8 | Not started. 48 channels from the DAW back to the WING |
| 11 Windows sound device | Rest of 6 | Not started. Needs a driver signed by Microsoft |
| 12 Hardening | 9 | Not started |

The brief's phase 5, using an existing virtual device, was skipped.

## Where the brief is out of date

- **Our own driver came first** (brief 8.3, 15 and 17). It was the least certain part, and
  off-the-shelf virtual devices may not offer 48 channels. It is an ordinary DLL, so it needs
  no kernel driver.
- **Lost packets are sent again** (brief 6.2). The receiver asks the sender for missing packets
  while there is still time to play them. This is part of our UDP protocol, not TCP.
- **Clock drift is handled without resampling** (brief 6.9). The driver follows the sender's
  clock by handing audio to the DAW very slightly faster or slower, so samples are not altered.
- **ASIO is the first route to try with the WING.** Standard Windows audio only shows the channel count that
  Windows is set to, not what the hardware can do.
- **The protocol's main choices are made** (brief 6.3 to 6.6): 1 ms packets of 8 channels each,
  24-bit, big-endian, with a 52-byte header. 48 channels take about 61 Mbit/s on
  the wire.
- **Discovery and control are our own, and small** (brief 6.11). Each program announces itself on
  the local network, and takes signed instructions. The computer that plays keeps its own
  connection and asks for the audio, so nothing central has to stay running.

## Main results

| Test | Result |
|---|---|
| 48 channels to Reaper on a second laptop, sender on Wi-Fi, 508 seconds | 224 packets went missing, all 224 were recovered, no silence |
| The same setup before lost packets were sent again, 476 seconds | 1,132 packets lost, 208 ms of silence |
| 48 channels captured through ASIO, one computer, 10 minutes | 3.6 million packets, none lost, every sample correct |
| The DAW's stereo mix through a bad network (8% lost), one computer, 35 seconds | 3,147 packets lost, all recovered, no breaks in the sound |
| 48 channels captured through ASIO, then a deliberately bad network (about 9% lost), to our driver, 4 runs of 10 seconds | No silence. Similar runs had 0 to 2 ms each |
| Both laptops on Wi-Fi, 30 seconds, before lost packets were sent again | 92% lost, cause not found |
| Two laptops on Wi-Fi, 8 channels there and the mix back, mix held for 200 ms, 288 seconds | 2.7 seconds of silence. 2,136 packets late, 519 missing, 479 recovered |
| The same, held for 500 ms, 403 seconds, with the sender stopped and started again on purpose | 5.4 seconds of silence, and the connection came back by itself |
| The same, held for 500 ms, 279 seconds | 3.8 seconds of silence. 2,171 packets late, 307 missing |
| The Wi-Fi of each laptop, measured with ping for about 2 minutes | One: nothing over 23 ms. The other: 11 answers over 200 ms, the slowest 3 seconds. That explains the silence above |
| Sender stopped and started again, pretend computers on one real one | Sound back about 1 second after it started |
| DAW stopped and started again, the same way | Sound back after about 1 second |
| The mix as OBS would capture it from `osa-listen`, the same way, 18 seconds | No breaks in the sound |
| A capture driver that hangs, simulated | `osa-send` notices, ends the stuck part and starts it again |
| Laptop microphone to the test receiver, one computer, 10 seconds | No packets lost, no silence. Windows reported 3 glitches |
| Simulated clocks 100 ppm apart, 10 minutes each way | Every sample correct |

In Reaper, inputs 1, 2 and 48 were recorded, and judged from the waveforms on screen. The
two-laptop recordings were not checked sample by sample.

## Not proven yet

- Anything with a real WING, including how many channels its driver offers.
- Runs of several hours. The longest between two laptops is about 8 minutes.
- All 48 inputs recorded at once in Reaper. Only inputs 1, 2 and 48 have been.
- Real sound, rather than test tones, between the two laptops.
- The stereo mix in OBS, and between two computers without gaps.
- The installer on a real computer, and the Controller between two.
- More than two computers.
- Separate channels from real hardware. The microphone's 4 channels are identical.
- Both laptops on wired Ethernet. The sending laptop has no Ethernet port, so it needs an adapter.
- Total delay from console to DAW. The driver holds audio for 100 ms by default, and the
  two-laptop runs used 200 ms. Capture and DAW buffers add to that.

Other limits:

- **The mix can only be heard through `osa-listen`**, not by choosing OSA as a microphone in a
  Windows program. That is phase 11.
- Nothing goes back to the WING yet.
- All inputs of a DAW come from one console. Mixing channels of two consoles is not possible.
- The programs are not signed, so Windows warns before it runs the installer.
- At most 4 computers can play the same audio.
- Instructions are authenticated, but the audio itself is neither authenticated nor encrypted.

## Decisions from section 16 of the brief

| Question | Answer |
|---|---|
| Operating systems | Windows 11 on the sending laptop. The receiving laptop also runs Windows |
| DAW | Reaper (tested with 7.86) |
| Channels and sample rate | 48 channels at 48 kHz |
| Virtual device | Our own ASIO driver |
| Network | Tested through a home router. The final setup is not decided |
| WING model, firmware and ASIO driver | Not known yet |
| Streaming software | OBS, on its own computer. The WING makes the front-of-house mix, and Reaper the broadcast mix |

OSA's own code is open source under MIT or Apache 2.0. Ready-made programs that contain
Steinberg's ASIO SDK have to follow its terms too (GPLv3, or a signed agreement).

## Next steps

1. Install the new version on both laptops, and connect them in the Controller.
2. Get a USB-to-Ethernet adapter, and repeat the test with both laptops wired, recording all 48
   inputs in Reaper.
3. Connect the WING, record every channel, then run for several hours.
4. Capture Reaper's mix in OBS on the streaming computer.
5. Start phase 10, the virtual soundcheck.
