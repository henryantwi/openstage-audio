# OpenStage Audio: progress since the brief

**Date:** 31 December 2026

This is for the Claude chat that wrote `openstage_audio_project_brief.md` (version 0.1.0-draft,
30 December 2026). It covers what has been built since, what the tests showed, and where the
brief is now out of date.

## Where things stand

The whole path works, from one laptop to Reaper on another, with **48 channels of test tones**.
It has **not been tried with a WING yet**.

The software for capturing a real device and sending it is also built. It has only been tested
on one computer, using the laptop's microphone and a stand-in for the console: our own ASIO
driver playing test tones.

There is no deadline. The plan is to build everything, one phase at a time.

## What exists

It is a Rust workspace for Windows 11. Sending and the ASIO device are 48 kHz only.

| Part | What it does |
|---|---|
| `osa-devices` | Lists audio devices and what they report |
| `osa-capture` | Records every channel of a device to its own WAV file |
| `osa-send` | The bridge: captures a device, or makes test tones, and sends every channel |
| `osa-receive` | Test receiver: checks or saves what arrives, and reports loss and delay |
| `osa_asio.dll` | The "OpenStage Audio" ASIO device: 48 inputs, and 2 outputs whose sound is thrown away for now. It receives the network audio itself, so there is no separate receiver program |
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
| 7 Full virtual device | Rest of 6 | Next: installer, reconnecting by itself, setting changes |
| 8 Desktop controller | 7 | Not started |
| 9 Two-way audio and routing | 8 | Not started |
| 10 Hardening | 9 | Not started |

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

## Main results

| Test | Result |
|---|---|
| 48 channels to Reaper on a second laptop, sender on Wi-Fi, 508 seconds | 224 packets went missing, all 224 were recovered, no silence |
| The same setup before lost packets were sent again, 476 seconds | 1,132 packets lost, 208 ms of silence |
| 48 channels captured through ASIO, one computer, 10 minutes | 3.6 million packets, none lost, every sample correct |
| 48 channels captured through ASIO, then a deliberately bad network (about 9% lost), to our driver, 4 runs of 10 seconds | No silence. Similar runs had 0 to 2 ms each |
| Both laptops on Wi-Fi, 30 seconds, before lost packets were sent again | 92% lost, cause not found |
| Laptop microphone to the test receiver, one computer, 10 seconds | No packets lost, no silence. Windows reported 3 glitches |
| Simulated clocks 100 ppm apart, 10 minutes each way | Every sample correct |

In Reaper, inputs 1, 2 and 48 were recorded, and judged from the waveforms on screen. The
two-laptop recordings were not checked sample by sample.

## Not proven yet

- Anything with a real WING, including how many channels its driver offers.
- Runs of several hours. The longest between two laptops is about 8 minutes.
- All 48 inputs recorded at once in Reaper. Only inputs 1, 2 and 48 have been.
- Real sound, rather than test tones, between the two laptops.
- Separate channels from real hardware. The microphone's 4 channels are identical.
- Both laptops on wired Ethernet. The sending laptop has no Ethernet port, so it needs an adapter.
- Total delay from console to DAW. The driver holds audio for 100 ms by default, and the
  two-laptop runs used 200 ms. Capture and DAW buffers add to that.

Other limits:

- **Reaper can record the channels, but the mix has no way out yet.** A DAW uses one ASIO device
  at a time, and ours throws its outputs away. So the mix cannot be heard or streamed while
  OpenStage Audio is selected, unless the DAW offers another route. Sound from the DAW is
  planned for phase 9.
- The protocol only covers audio and requests to send it again. There is no discovery, control
  channel or channel naming (brief 6.11), so the receiver's address is typed in by hand.
- A sender that loses its device has to be restarted by hand.
- Only one receiver is supported, and the audio is not encrypted or authenticated.

## Decisions from section 16 of the brief

| Question | Answer |
|---|---|
| Operating systems | Windows 11 on the sending laptop. The receiving laptop also runs Windows |
| DAW | Reaper (tested with 7.86) |
| Channels and sample rate | 48 channels at 48 kHz |
| Virtual device | Our own ASIO driver |
| Network | Tested through a home router. The final setup is not decided |
| WING model, firmware and ASIO driver | Not known yet |
| Streaming software | Not decided |

OSA's own code is open source under MIT or Apache 2.0. Ready-made programs that contain
Steinberg's ASIO SDK have to follow its terms too (GPLv3, or a signed agreement).

## Next steps

1. Send the microphone's sound to Reaper on the second laptop.
2. Get a USB-to-Ethernet adapter, and repeat the test with both laptops wired,
   recording all 48 inputs in Reaper.
3. Connect the WING, record every channel, then run for several hours.
4. Start phase 7.
