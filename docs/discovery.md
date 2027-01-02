# Phase 0 discovery notes

Last updated: 31 December 2026

## Findings

**Standard Windows audio cannot tell us what the WING supports.** We use CPAL 0.18.2,
whose WASAPI (standard Windows audio) support is shared-mode only. It reports the
channel count Windows is currently set to, not the hardware's maximum. For playback
it also lists formats that Windows would convert. `osa-devices` labels these results
so they are not mistaken for device limits.

**ASIO is therefore the first route to test for the WING.** `osa-devices` builds and
runs with ASIO support. It has not read a real ASIO device yet, because this machine
has no ASIO drivers.

**The ASIO build needs two workarounds**, both in `scripts/build-asio.ps1`. SDK 2.3.5
needs its root folder on the include path, and libclang 18 needs Microsoft's version
check turned off. The full LLVM toolkit is not needed.

**The ASIO SDK is dual-licensed:** GPLv3, or Steinberg's own licence, which must be
signed before publishing. OSA's own code is MIT or Apache 2.0, which can be combined with
GPLv3 code. So our programs that contain the SDK can be shared under GPLv3 without a signed
agreement. The repository itself contains no SDK code.
The SDK also includes a sample driver to study for phase 2.

**The capture pipeline handles 48 channels.** `osa-capture` recorded 10 seconds of 48
simulated channels with nothing dropped, and every channel held the right tone. The
simulator does not exercise a real audio driver.

**Recording from real hardware works through standard Windows audio.** The laptop's
microphone array recorded 9.99 seconds at 48 kHz with nothing dropped. Three things to
know about that recording:

- Windows reported one glitch, at 0.00 s, as the stream started. An earlier recording,
  made with the microphone muted, had 3 glitches at unknown times.
- The first 0.5 s is silent on every channel.
- All 4 channels are identical. The simulator test shows that `osa-capture` keeps
  channels separate, so the copying probably happens in Windows or the microphone
  driver. This recording therefore does not prove separate channels from real hardware.

**Recording 48 separate channels through ASIO works.** With the OpenStage Audio test
driver installed, `osa-capture` recorded 10 seconds from it. All 480,000 samples on every
channel matched the expected tone, with nothing dropped and no glitches. This covers the
route the WING will use, but not the WING's own driver.

**The prototype ASIO driver works in Reaper.** It is an ordinary DLL written in
Rust, with no kernel driver. A C++ test program built with Steinberg's own headers ran
it for 10 seconds with 256-frame buffers: all 48 tones were correct, it kept real-time
speed, and the longest gap between buffers was 6.5 ms against an ideal 5.3 ms.

Reaper 7.86 opened it with 48 inputs and 2 outputs at 48 kHz and 256 frames. It recorded
inputs 1, 2 and 48 at the same time, each with the expected tone and level, judged from the
waveforms on screen. Long recordings, all 48 inputs at once in Reaper, and removing the
driver with the script are untested. Current limits:

- 48 kHz only, and 64-bit DAWs only.
- Its 2 outputs are discarded. A DAW uses one ASIO device at a time, so the sound cannot
  be heard through speakers while OpenStage Audio is selected, unless the DAW offers
  another route.
- When it plays test tones, its timing comes from the computer's clock.

**Network transport works on one computer.** `osa-send` sent 48 channels to `osa-receive`
over the loopback address for 20 seconds: 120,000 packets, none lost, every sample correct.
One packet was 54.6 ms later than the fastest, with nothing but Windows in the way, so the
phase 5 jitter buffer has to cope with pauses in the programs as well as the network.

**Network transport works between two laptops, if the connection is good.** Each run sent
48 channels for 30 seconds through a home router, with the sending laptop on Wi-Fi. Every
sample that arrived was correct in both.

| Receiving laptop | Lost | Typical extra delay | Slowest 1% | Worst |
|---|---|---|---|---|
| Wi-Fi | 91.6% | 8,163 ms | 12,262 ms | 12,278 ms |
| Ethernet | 0% | 1.5 ms | 13.8 ms | 145.9 ms |

The Ethernet run received 179,983 of the 180,000 packets sent. The report counts loss only
between the first and last packets received, so the other 17, about 3 ms of audio, were lost
at the very start or end. The cause of the poor Wi-Fi run was not found. A run with both
laptops on Ethernet is still needed to finish phase 4.

**The receiver must remember more packets than expected.** It first remembered 128, which
is only 21 ms of 48-channel audio, and threw away late packets that were still useful. It
now remembers 8,192, or 1.4 seconds.

**The driver plays network audio live and follows the sender's clock.** It never resamples.
It asks the DAW for buffers very slightly faster or slower, so the samples that arrive are
the samples the DAW gets. Tested on one computer:

| Test | Result |
|---|---|
| Simulated clocks 100 ppm apart either way, 10 minutes each | Every sample correct, no gaps |
| Simulated 150 ms stalls every 7 seconds, 200 ms delay | No gaps |
| Simulated 1% packet loss | Only the lost audio is silent, and the rest stays in time |
| Simulated lasting 100 ms rise in network delay | One jump, then clean audio |
| `osa-send` to the driver in a C++ test program, 48 channels, 10 seconds | Every sample correct, longest gap between buffers 6.9 ms |
| Real driver, sender 300 ppm fast, 3 minutes | Every sample correct in two runs, and the drift measured as 281 ppm |

**Sending and receiving must run at audio priority.** In one 3-minute test the driver went
silent for 9 seconds in total. The cause was the sender: whenever a browser or virus
scanner kept the processor busy, it could fall behind, by up to 0.9 seconds in a repeat.
Side by side on a busy computer, an ordinary sender was up to 74 ms late while one at audio priority was
never over 20 ms late. `osa-send` and the driver now use audio priority.

The default delay is 100 ms because the worst packets seen so far were 55 ms late on one
computer and 146 ms late with the sender on Wi-Fi.

**Reaper on a second laptop plays and records the network audio.** This laptop sent 48
channels over Wi-Fi through a home router to the second laptop on Ethernet, with a 200 ms
delay set. Reaper 7.86 recorded inputs 1, 2 and 48 with the expected tones and levels,
judged from a screenshot of the start. After 476 seconds the driver reported:

| Measure | Result |
|---|---|
| Packets lost | 1,132 of 2,855,898 (0.04%) |
| Silence from missing audio | 208 ms in total |
| Packets too late to play | 0 |
| Jumps | 0 |
| Sender's clock compared with the receiver's | -3.8 ppm, or about 14 ms an hour |

Where the lost packets went is not known. Wi-Fi is the likely place, and a run with both
laptops on Ethernet will show it. The recorded files were not checked sample by sample.

**Asking for lost packets again repairs almost all dropouts.** The receiver notices a gap
and asks the sender for the missing packets while there is still time to play them. Tested
on one computer, through a program that throws away 40 ms of traffic every half second and
1% of the rest, in both directions. That is far worse than the two-laptop run above.

| Test | Lost on the way | Asked for | Result |
|---|---|---|---|
| `osa-send` to `osa-receive`, 20 seconds, 6 times | 8% | 61,331 | All repaired, except 272 packets lost in the last 50 ms before the sender stopped |
| `osa-send` to the driver in a C++ test program, 10 seconds, 3 times | 8% | 15,270 | All repaired, no silence |
| `osa-send --no-resend` to `osa-receive`, 20 seconds | 8.6% | 2,669 | None repaired |
| Test sender 300 ppm fast to the driver, dropouts of 30 ms, 3 minutes, 3 times | 6% | All | All repaired, every sample correct |

**When to ask again matters.** Waiting too long leaves too few tries. Asking too early
repeats packets that are only waiting their turn, which crowds the network. The sender
answers in order, so the receiver now holds back while answers to earlier requests are
still arriving. In simulations with dropouts of 200 ms, that cut silence from about 10 ms
to under 1 ms, and needless repeats from about 16% to 2%.

Asking cannot help in these cases:

- Repairs need time too, so a dropout has to be shorter than `delay_ms` less one DAW buffer.
  In simulations with a 100 ms delay, dropouts of 80 ms were repaired with a 256-frame
  buffer, but only 50 ms with a 2048-frame one.
- Packets lost in the last moments before a sender stops are not repaired, because the
  sender is no longer there to answer.
- A network with just too little capacity gets worse, because the repeated packets take up
  room too. In 15-second simulations with 95% of the capacity needed, silence rose from
  0.5 to 3.1 seconds at worst. With 90% it rose by up to 9%, because the receiver stops
  asking for a while when it does not help. Wired gigabit Ethernet has about 16 times the
  capacity needed. On a poor network, `osa-send --no-resend` turns resending off.
- If the time an answer takes suddenly jumps, on a network that is also nearly full, there
  can be a fraction of a second of silence while the receiver adapts.

**It works between two laptops too.** The same setup as the 476-second run above, with
the new sender and driver: 48 channels over Wi-Fi through the home router to Reaper on the
second laptop, with a 200 ms delay. After 508 seconds the driver reported:

| Measure | Before asking again | With asking again |
|---|---|---|
| Played | 476 s | 508 s |
| Packets missing when expected | 1,132 | 224 |
| Recovered by asking | Not available | 224 |
| Silence from missing audio | 208 ms | 0 ms |
| Packets too late to play, and jumps | 0 | 0 |
| Sender's clock compared with the receiver's | -3.8 ppm | -3.8 ppm |

Fewer packets went missing in the second run, so part of the improvement is a better
connection that day. This is one run, and the recording was not checked sample by sample.

**Captured audio travels as well as test tones.** `osa-send` can now capture a device. The
OpenStage Audio driver, set to play its 48 test tones, stood in for a console, so this covers
the ASIO route that the WING will use, but not the WING's own driver.

| Test | Result |
|---|---|
| ASIO capture to `osa-receive`, 20 seconds | 120,000 packets, none lost, every sample correct |
| ASIO capture to `osa-receive`, 10 minutes | 3,600,000 packets, none lost, every sample correct, no glitches, worst extra delay 6.9 ms |
| ASIO capture through the bad network above to the driver, 10 seconds, 4 times | 21,364 packets asked for, no silence |
| Test tones through the same network, 4 times | 21,434 packets asked for, 3 ms of silence in total |

Eleven ASIO runs of slightly older versions had 0 to 2 ms of silence each, 6 ms in total,
mostly from packets that this network threw away two or three times in a row.

**Sound cards deliver audio in lumps, which leaves less time for repairs.** The receiver's
delay starts from the fastest packets, which are the last ones of each lump. The first ones
have already waited for a whole device buffer. In simulated runs through the same bad network
with a 100 ms delay, sending each lump at once raised silence from about 5 ms with smooth
audio to between 12 and 21 ms with lumps of 5 to 10 ms, and to over 10 seconds with 43 ms, the
largest ASIO buffer (each over 40 runs of 4 seconds). So `osa-send` spreads each lump out
evenly. That adds a delay of one device buffer, and needs no change to the receiver.

**Streams with few channels were repaired too slowly.** Resending was limited to 1.5 times the
new packets, which is only one per millisecond for up to 8 channels. After a 40 ms dropout
there was no time left to ask twice. Four channels through the bad network had 10 to 46 ms of
silence in 10 seconds. Now at least 4 packets may be sent again each millisecond, and it is 1
to 2 ms.

**Live sound from the laptop's microphone arrives.** `osa-send` captured it through standard
Windows audio and sent it to `osa-receive` on the same computer: 10 seconds, 4 channels, no
packets lost and no silence. Windows reported 3 glitches. In the run that recorded when they
happened, all were in the first 0.02 seconds, while the device was starting. The 4 channels
were identical again, as in phase 1. The microphone has not been through the bad network since
the change above; only test tones have.

## Phase 7: the stereo mix

The driver sends what the DAW plays on its 2 outputs, and `osa-listen` plays that on another
computer. These tests ran on one computer. A small program stood in for the DAW, and played a
different quiet sine on each output. Another recorded what `osa-listen` played, through the
Windows feature that OBS uses to capture one program's audio. OBS itself has not been tried.

| Test | Result |
|---|---|
| 30 seconds | Nothing lost, no breaks in the sound |
| 35 seconds through a bad network, which threw away 8% of the packets | 3,147 packets lost, all recovered, no breaks |
| 48 channels in and the mix out at once, with the DAW stopped for 4 seconds and started again | Both parts of 12 seconds without a break |

Noise was about 80 dB below sines that were themselves at -60 dB, which is about the limit of
24-bit audio.

**This end has to change the speed of the audio.** The ASIO driver is its own clock, so it can
follow the sender exactly. A sound card is not, so `osa-listen` resamples by a tiny amount. In
these runs the speed stayed within 60 ppm of the original, a tenth of a hundredth of a semitone.
In simulations with clocks up to 400 ppm apart, 3 minutes played without a break.

**The mix leaves one buffer late.** The driver sends each buffer when it asks for the next one,
because a DAW has until then to fill it.

**A DAW that hangs leaves a gap.** After 200 ms the driver stops waiting to catch up. It notes
how much time passed, so that the rest of the mix stays on time.

## Phase 8: finding and connecting

Three pretend computers ran on one real one, each with its own folder and ports, on a network
that only exists inside the computer: the console's `osa-send` with 48 test tones, a small
program in place of the DAW with our driver, and `osa-listen`. They were connected with `osa`.

| What happened | Result |
|---|---|
| `osa-send` was killed and started again | The driver noticed after 4.8 seconds. Sound was back about 1 second after the start |
| The DAW was killed and opened again | Sound was back after 1.1 seconds, without connecting again |
| `osa-listen` was killed | The driver stopped sending the mix after 14 seconds |
| `osa-listen` was started again | Sound was back after 1 second |

Apart from those interruptions nothing was lost, and there was no silence.

**A computer that comes back says so.** At first the sound took 4.9 seconds to return, because
the driver kept asking at the sender's old port. Now a program that closes says goodbye, and
one that hears it looks again at once.

**Bluetooth headphones break up the sound.** With them as the default output, a recording of
`osa-listen` had breaks. With the laptop's own speakers it had none.

**One computer that was switched off held up all others.** Windows makes a program wait when it
cannot get rid of large packets. Sending to an address where nobody is took up to 569 ms for one
packet, and 3 seconds of audio took up to 10.5 seconds. Now `osa-send` hands packets over without
waiting, for each receiver apart. The longest wait was then 1.2 ms. With eight such computers,
given up on one after another, the one that was there never went without a packet for more than
5 ms.

**A cable has to be tried again and again.** In simulations, a cable that was plugged in later
was only used after Wi-Fi failed. Now a receiver tries it while the audio goes on, and moves once
it works, with less than half a second of silence. It stays where it is if the cable is too slow
for everybody on it.

**Recordings of old messages are a real danger.** Somebody without the system code could repeat
an old announcement, which has a valid signature. In simulations and on real sockets, that hid
running programs or ended the sound for 40 seconds. Two rounds of looking for such tricks found
seven, which the tests now try.

**Some drivers hang.** So `osa-send` runs twice: one copy does the work, and the other starts it
again if it hangs or crashes. That was tried with pretend hangs, not with a real driver.

### Two real laptops on Wi-Fi

Later, two laptops did this through a home router, both on Wi-Fi: 8 channels of test tones into
Reaper, and Reaper's mix back to the first laptop. They found each other at once, and connected
again by themselves after a restart. The sound had gaps, though:

| Waiting time of the mix | Time | Silence | Packets late | Missing | Repaired |
|---|---|---|---|---|---|
| 200 ms | 288 s | 2.7 s | 2,136 | 519 | 479 |
| 500 ms, and the sender was restarted once | 403 s | 5.4 s | 0 | | |
| 500 ms | 279 s | 3.8 s | 2,171 | 307 | |

**The Wi-Fi of one laptop stops for up to 3 seconds.** Its answers to ping took over 200 ms 11
times in about 2 minutes, over 500 ms 6 times, and 3 seconds at worst. The other laptop never
needed more than 23 ms. No waiting time covers that, so a cable is the answer.

**Reaper lets go of the device** when it is stopped and another window is in front, unless that is
switched off in its settings. The sound then stops until Reaper is in front again.

## Phase 9: the windows and the installer

Everything here ran on one laptop. Three pretend computers ran in it at the same time, each
with its own folder: a console with named channels, a DAW, and a computer that plays the mix.
The installer first ran in a practice folder, without changing Windows. Then it updated the laptop
itself, which kept its name, code and connections.

The windows were operated from scripts, which clicked, typed and took pictures of every page.

| Tried | Result |
|---|---|
| One channel was patched to another input | It was heard there, and the rest went on |
| Three changes were taken back in a row | Everything was as before |
| Somebody else changed the same thing first | Taking back was refused, and their change stayed |
| A name was typed, and the window was closed at once | The name was sent |
| The computer that played the mix was killed | It was listed as a problem within 20 seconds |
| The laptop was too busy | The log blamed the computer for the gap, not the network |

**Taking back the last change is not simple.** At first, a third Ctrl+Z failed, because the
changes had lost their order. And a change that arrived late could undo what somebody else did in
between. Now each change says which state it is based on, and is refused if that has passed.

**A computer that is gone is easily overlooked.** It used to vanish from the list, which then
looked fine. Now it stays there and is a problem, unless somebody closed its program.

**An update must not change how the sender runs.** The installer stops running programs and
starts them again. So the sender now reports its options, and the installer uses the same ones.

### Two laptops, two kinds of Wi-Fi

Then both laptops had the new version. One sent test tones to Reaper on the other, and played
Reaper's mix. The Controller started everything.

| Network | Channels | Reaper's inputs | Silence there | Silence in the mix |
|---|---|---|---|---|
| Home router, 130 Mbit/s link | 8 | 246 s | 100 s, and nothing repaired | about half the time |
| Hotspot of a phone, 5 GHz, 433 Mbit/s link | 8 | 371 s | 1.5 s, in one pause | 2 s, in the same pause |
| The same | 48 | about 6 minutes | 0.3 s, and about 2,100 packets repaired | 0.1 s |

Inputs 1, 2 and 48 were recorded in Reaper during the last one.

**The home router was full, not broken.** Without OSA, it answered a ping in about 1 ms. With only the
mix, that took about 430 ms, and with everything about 870 ms. Lost packets then came back too late to
play. The mix sends 1,000 small packets a second, which is hard on slow Wi-Fi. Fewer and larger ones
should help.

**The message about that is wrong.** The status file said that the sender may be out of date, when the
network was too slow. It also called the sender `?/console`, without its name.

**The phone kept up with 48 channels**, about 60 Mbit/s, for six minutes. That is good for practice. It
still paused, so a show needs cables.

## Development machine

| Item | Found |
|---|---|
| System | Windows 11 Pro, Rust 1.99.0, Visual Studio 2022 C++ build tools |
| libclang | 18.1.1, unpacked in a temporary folder with ASIO SDK 2.3.5 |
| ASIO drivers | OpenStage Audio (our prototype) |
| Audio devices | Realtek speakers (2 channels), Intel microphone array (4 channels, 48 kHz) |
| Network | Wi-Fi only, plus Thunderbolt 3. The second laptop has gigabit Ethernet (Intel I219-LM) |
| WING | Not connected |

## Still to find out

1. The WING model and firmware version.
2. How many channels its ASIO driver offers at 48 kHz, and in what sample format.
3. Whether it records all of them for two hours without dropouts, tested in Reaper.
4. Which two laptops will be used, and whether both have gigabit Ethernet.
5. The DAW and streaming software on the receiving side.
