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
| 7 | Full virtual device | The driver has an installer, reconnects by itself and handles setting changes |
| 8 | Desktop controller | A user can set up and monitor OSA without the command line |
| 9 | Two-way audio and routing | The DAW can send audio back, and several receivers can connect |
| 10 | Hardening | Pairing, authentication, soak tests, installers and more mixers |

## Changes from the original brief

- **The virtual device starts in phase 2, not phase 6.** It is the least certain
  part, and off-the-shelf virtual devices may not offer 48 channels.
- **Clock drift is part of the first end-to-end version.** Two devices set to 48 kHz
  never run at exactly the same speed. At a 50 ppm difference, a 10 ms buffer is used
  up in about 3 minutes.

Phases 2 to 5 use a simulated source, so they do not need the WING.
