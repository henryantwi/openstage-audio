# OSA Protocol

**Protocol version:** 1 (draft). It may change without notice until the first release.

This document defines the protocol. If the Rust code disagrees with it, the code is wrong.

## Scope

Version 1 defines two packets, both sent over UDP: the **media packet**, which carries
uncompressed audio, and the **resend request**, which asks for lost ones again.

It does not yet define discovery, stream setup, channel names, clock synchronization,
authentication or encryption. Those will use other packet types.

## Conventions

- Every number is unsigned and big-endian, unless stated otherwise.
- Channels are numbered from 0 on the wire. Programs should show them from 1.
- A **frame** is one sample from every channel at one instant.
- One UDP datagram holds exactly one packet.
- **Must** marks a rule that every implementation has to follow.

## Media packet

A packet is a 52-byte header followed by audio.

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | Magic | The ASCII letters `OSAP` |
| 4 | 1 | Version | 1 |
| 5 | 1 | Packet type | 1 for media |
| 6 | 2 | Header length | Bytes before the audio. At least 52, and a multiple of 4 |
| 8 | 8 | Device ID | Identifies the sending device. Chosen at random once, then kept |
| 16 | 4 | Session ID | Chosen at random each time the stream starts |
| 20 | 2 | Stream ID | Identifies a stream within the device. OSA uses 0 for a captured device, and 1 for a DAW's mix |
| 22 | 2 | Flags | See below. Send 0 for undefined flags, ignore them on receipt |
| 24 | 4 | Sequence number | Increases by 1 with each packet of the stream |
| 28 | 4 | Sample rate | In Hz, from 8,000 to 384,000 |
| 32 | 8 | Timestamp | Position of the packet's first frame, counted from the start of the session |
| 40 | 2 | Total channels | Channels in the whole stream, from 1 to 1,024 |
| 42 | 2 | First channel | The first channel in this packet |
| 44 | 2 | Channel count | Channels in this packet, at least 1 |
| 46 | 2 | Frame count | Frames in this packet, at least 1 |
| 48 | 1 | Sample format | See below |
| 49 | 3 | Reserved | Send 0, ignore on receipt |

### Flags

| Bit | Meaning |
|---|---|
| `0x0001` | **Resent.** This is another copy of a packet, sent because a receiver asked for it |

Everything else in a resent packet **must** be the same as in the first copy. Since this bit
can differ between copies, any authentication added later has to treat it as 0.

### Audio

Samples are signed, interleaved by frame: every channel of the first frame, then every
channel of the second, and so on. There is no padding.

| Sample format | Bytes per sample | Meaning |
|---|---|---|
| 1 | 3 | 24-bit signed integer |
| 2 | 4 | 32-bit signed integer |

There is no separate payload length. The audio **must** be exactly
`channel count x frame count x bytes per sample` long, filling the rest of the datagram.

### Size limit

A packet **must not** be larger than 1,452 bytes. That fits a standard 1,500-byte Ethernet
frame over IPv4 or IPv6, so packets are never split up on the way.

### Channel groups

A stream with too many channels for one packet is split into groups. Packets covering the
same instant have the same timestamp and different first channels. Each has its own
sequence number.

The recommended layout for 48 channels at 48 kHz is 6 packets each millisecond, each with
8 channels, 48 frames and 24-bit samples. Each packet is 1,204 bytes. That is 6,000 packets
a second, and about 61 Mbit/s on the wire including Ethernet, IP and UDP overhead.

## Sequence numbers

The sequence number starts at any value and returns to 0 after 4,294,967,295.

To compare two sequence numbers, subtract them and read the 32-bit result as a signed
number. Positive means the first is newer.

Within one session, a receiver treats a packet as:

- **Next** if it is 1 newer than the newest seen.
- **After a gap** if it is more than 1 newer. The packets between are missing until they
  arrive.
- **Late** if it is older than the newest and has not been seen.
- **Duplicate** if it has been seen already. Receivers **must** discard duplicates.

A receiver only needs to remember a limited number of recent packets, but that **must**
cover at least as long as it waits for late ones. At 6,000 packets a second, waiting 200 ms
means remembering at least 1,200 packets. It **must** discard packets older than that, because it cannot tell whether they are
duplicates. It also discards packets older than the first one it saw in the session.

## Timestamps

The first frame of a session has timestamp 0. If the sender loses audio before sending it,
it **must** still advance the timestamp by the lost frames, so later audio stays in the
right place. That is only possible if it knows how many were lost. Some devices only report
that something was lost, and then the timestamps carry on without a gap.

Receivers **must** place audio by timestamp, never by arrival time.

Timestamps count the sending audio device's samples. They say nothing about wall-clock
time.

## Asking for lost packets

A receiver **may** ask the sender for missing packets. Senders do not have to answer, and
older ones ignore the request.

### Resend request

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | Magic | The ASCII letters `OSAP` |
| 4 | 1 | Version | 1 |
| 5 | 1 | Packet type | 2 for a resend request |
| 6 | 2 | Header length | Bytes before the ranges. At least 24, and a multiple of 4 |
| 8 | 8 | Device ID | Of the sender being asked |
| 16 | 4 | Session ID | Of the stream |
| 20 | 2 | Stream ID | Of the stream |
| 22 | 2 | Flags | None defined. Send 0, ignore on receipt |

One or more ranges follow, up to the end of the packet. Each is 8 bytes:

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | First | The first sequence number wanted |
| 4 | 2 | Count | How many consecutive packets are wanted, at least 1 |
| 6 | 2 | Reserved | Send 0, ignore on receipt |

The counts **must not** add up to more than 4,096, and the request **must not** be larger
than 1,452 bytes.

### Receivers

- Send requests from the socket that receives the audio, to the address and port the audio
  comes from. Firewalls then treat them as replies.
- Wait a moment before asking (OSA waits 2 ms), in case packets only overtook each other.
- Only ask for packets that can still arrive in time to be played.
- Ask again if there is no answer, but not before one could have arrived.
- Do not ask again for packets while the sender is still answering earlier requests. It
  answers in order, so they are probably still waiting to be sent.
- Stop asking for a while if most answers come too late. On an overloaded network, more
  traffic makes things worse.

### Senders

- **Must** ignore requests whose device, session or stream ID is wrong.
- **Must** send the packets only to where the stream already goes, never to wherever a
  request came from. Otherwise a forged request could aim traffic at someone else.
- **Must** limit resending. In each millisecond OSA sends at most 1.5 times as many old packets
  as new ones, or 4 if that is more. Over time it sends a quarter as many.
- **Must** set the Resent flag on every packet sent again. Receivers use it to judge whether
  asking helps.
- **Should** send packets in the order they were asked for.
- Send new audio first when running late.
- **Should** spread packets evenly in time, even if the audio device delivers many
  milliseconds at once. The receiver's delay starts from the fastest packets, so those that
  waited in a buffer have less time left to be repaired.

## Session changes

A new session ID means that the sender restarted. The receiver **must** forget the old
sequence numbers and timestamps. The sample rate, sample format and total channels stay the
same throughout a session.

A delayed packet from the old session can arrive after the new one starts. A receiver
**should** ignore the session it just left, so it does not switch back and forth.

## Rejecting packets

A receiver **must** discard a packet, without using any of it, if:

1. It is shorter than 52 bytes or longer than 1,452 bytes.
2. The magic, version or packet type is not one it supports.
3. The header length is below 52, not a multiple of 4, or beyond the end of the packet.
4. The sample rate, total channels, channel count, frame count or sample format is outside
   the values above.
5. First channel plus channel count is more than total channels.
6. Timestamp plus frame count does not fit in 64 bits.
7. The audio is not exactly the expected length.

A bad packet **must not** stop the stream or change the receiver's state.

The same applies to a resend request that breaks rule 2 or 3 (with 24 bytes instead of 52),
does not end exactly after a range, or breaks a limit above.

## Compatibility

- A longer header may add fields after byte 51. Receivers use the header length to find the
  audio, and ignore fields they do not know.
- New flags and packet types may be added within a version. Flags are only for information
  that is safe to ignore.
- Any other change to the media packet needs a new version number.

## Security

Version 1 has no authentication, so anyone on the network can send packets that look real.
Receivers **should** accept packets only from an address the user has chosen, and OSA should
only be used on a trusted network. Authentication must come before any packet type that
changes settings.

## Test vectors

`docs/protocol/vectors` holds reference packets as hexadecimal text. The script
`docs/protocol/make_vectors.py` builds them from this document alone, without using the Rust
code.

## Why these choices

- **Our own format, not RTP or AES67.** AES67 needs network clock synchronization (PTP),
  which USB audio cannot follow directly. The audio layout matches AES67's 24-bit format,
  which leaves room for a bridge later.
- **Every packet describes itself.** A receiver can start in the middle of a stream, before
  any control protocol exists. The cost is about 5% more data at the recommended layout.
- **Asking again, not TCP.** TCP holds back all later audio until a lost packet is repaired.
  Here only the missing audio waits, and only for as long as it is useful.
- **Asking again, not repair data.** Losses on Wi-Fi came in clumps of whole milliseconds,
  which would take the repair data with them.
- **A 64-bit timestamp.** It never wraps in practice, so receivers need no special handling.
