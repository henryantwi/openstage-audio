# OSA Protocol

**Protocol version:** 1 (draft). It may change without notice until the first release.

This document defines the protocol. If the Rust code disagrees with it, the code is wrong.

## Scope

Version 1 defines four packets, all sent over UDP:

1. The **media packet** carries uncompressed audio.
2. The **resend request** asks for lost ones again.
3. The **announcement** tells others that a program is running, and where.
4. The **control packet** connects programs, and carries instructions.

It does not yet define clock synchronization or encryption.

## Conventions

- Every number is unsigned and big-endian, unless stated otherwise.
- Channels are numbered from 0 on the wire. Programs should show them from 1.
- A **frame** is one sample from every channel at one instant.
- One UDP datagram holds exactly one packet.
- Names are UTF-8, at most 63 bytes long, without control characters and without a zero at
  the end.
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
- **Must** only answer requests that come from the address and port of somebody who gets
  the stream anyway, and only send the packets there. Otherwise a forged request could aim
  traffic at someone else.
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

The same applies to other packets that break rule 2 or 3 (with their own header length
instead of 52) or a limit above, and to a resend request that does not end exactly after a
range.

## Compatibility

- A longer header may add fields after byte 51. Receivers use the header length to find the
  audio, and ignore fields they do not know.
- New flags, packet types, kinds of control packets and kinds of records may be added within
  a version. Flags are only for information that is safe to ignore.
- Any other change to the media packet needs a new version number.

## Ports

Each program uses one UDP port for everything: audio, resend requests and control packets.
Firewalls then treat each of them as an answer to the others. Since only one program can
have a port, this also keeps two copies of a program from running at once.

| Port | Used by |
|---|---|
| 47800 | The OpenStage Audio device of a DAW |
| 47801 | `osa-listen` |
| 47802 | `osa-send` |
| 47803 | Announcements. All programs on a computer share it, so it only works for broadcasts |

## System code

The computers of a system share a **system code** of 80 random bits. Programs make it, and
people only copy it, because people would choose something that can be guessed.

People see it as 4 groups of 5 letters and digits, such as `K7QF5-2M9D8-T4B8R-HW3R0`. The
first 4 symbols of each group hold 5 bits each, highest first, in the alphabet
`0123456789ABCDEFGHJKMNPQRSTVWXYZ`. The last one finds typing mistakes: it is
`(1a + 3b + 5c + 7d + g) mod 32` for the values a to d of the group's other symbols and the
group's number g, from 1. When reading a code, O counts as 0, and I and L as 1.

Two values are made from it with HMAC-SHA-256, where the code is the key:

- The **signing key** is the HMAC of the ASCII text `OSA control 1`.
- The **key tag** is the first 4 bytes of the HMAC of `OSA tag 1`, or 1 if they are all 0. It
  tells different systems apart. Everyone can see it, so it proves nothing.

Announcements and control packets end with 16 bytes of **signature**: the first 16 bytes of
the HMAC-SHA-256, with the signing key, of everything before it. Receivers **must** check it,
in a time that does not depend on where the first difference is.

## Announcement

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | Magic | The ASCII letters `OSAP` |
| 4 | 1 | Version | 1 |
| 5 | 1 | Packet type | 3 for an announcement |
| 6 | 2 | Header length | Bytes before the name. At least 40, and a multiple of 4 |
| 8 | 8 | Device ID | Of the computer |
| 16 | 4 | Key tag | 0 if the computer has no system code |
| 20 | 4 | Run ID | Chosen at random each time the program starts |
| 24 | 4 | Address | The computer's IPv4 address on this network |
| 28 | 2 | Port | The program's own port |
| 30 | 2 | Flags | See below |
| 32 | 2 | Sources | The streams it offers: bit 0 for stream 0, and so on |
| 34 | 2 | Destinations | The destinations it has: bit 0 for destination 0, and so on |
| 36 | 4 | Revision | Changes whenever anything about its connections does |

The computer's name follows, and then the signature, which is all zeros without a code.

| Flag | Meaning |
|---|---|
| `0x0001` | **Asking.** Others should announce themselves soon |
| `0x0002` | **Leaving.** The program is closing |

- Programs send one from port 47803 to port 47803 of the broadcast address of each of their
  networks: when they start, 0.25 and 1 second later, and then every 2 seconds. Each has the
  address for its own network. On the same computer, 127.255.255.255 does this.
- A program is gone after 7 seconds without an announcement.
- When a program hears of another one, and then every 10 seconds, it also sends an
  announcement straight to the other's own port. That makes its own firewall expect packets
  from there.
- An announcement can be a recording of an old one. So it is **only a hint** where to look,
  and **must not** end or change a connection. It may make a program ask sooner, but programs
  **must** limit how often, so that recordings cannot make them flood the network.
- Leaving only counts for the run ID in it. Nobody can tell a recording of an old run from
  the program that runs now. So a program **should** count as running until every run that
  was heard in the last 7 seconds has left, and announcements of a run that has left
  **should** be ignored.
- Announcements with another key tag or a wrong signature **must not** be used for
  anything, except to tell people about them, and to answer a computer without a code that
  asks who is there.

## Control packet

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | Magic | The ASCII letters `OSAP` |
| 4 | 1 | Version | 1 |
| 5 | 1 | Packet type | 4 for control |
| 6 | 2 | Header length | Bytes before the body. At least 64, and a multiple of 4 |
| 8 | 8 | From device | Device ID of the computer that sends this packet |
| 16 | 8 | To device | Device ID of the computer that it is for |
| 24 | 4 | Key tag | |
| 28 | 4 | Counter | 0 in a Hello and a Welcome, and then 1 more with each packet |
| 32 | 8 | From nonce | The sender's number for this conversation |
| 40 | 8 | To nonce | The other side's number. 0 in a Hello |
| 48 | 4 | To address | The IPv4 address that the packet is sent to |
| 52 | 2 | To port | The port that the packet is sent to |
| 54 | 2 | Kind | See below |
| 56 | 8 | Reserved | Send 0, ignore on receipt |

The body follows, and then the signature.

A receiver **must** ignore the packet, without an answer, unless the signature is right, the
device ID is its own, and the address and port are its own. The last rule keeps somebody in
the middle from passing packets on and pretending to be the other side.

### Conversations

1. The asking side chooses a random nonce and sends **Hello** to each address that the other
   may have, best first.
2. The other side answers with **Welcome**: the same nonce, and one of its own. It stores
   nothing for this. OSA calculates its nonce from a secret, the time in steps of 30 seconds,
   the asking side's device ID, nonce, address and port.
3. Each packet after that has both nonces, and a counter that is higher than in any earlier
   packet of this side. The other side **must** ignore it if the nonces are not right, the
   counter is not higher, or it comes from another address or port.

A recording of an old conversation is useless, because the nonces are new each time. The
answering side **must** remember the counter of a conversation for as long as its nonce would
be accepted. If it has no memory left for that, it **must** refuse new conversations, and not
forget those, or any that is still in use.

### Kinds

| Kind | Name | Sent by | Body |
|---|---|---|---|
| 1 | Hello | Asking side | None |
| 2 | Welcome | Answering side | None |
| 3 | Lease | Destination | Stream ID (2), destination ID (2), run ID (4) |
| 4 | Grant | Source | See below |
| 5 | Release | Destination | Stream ID (2), destination ID (2) |
| 6 | Get state | Controller | None |
| 7 | State | Any program | See below |
| 8 | Connect | Controller | See below |
| 9 | Get labels | Controller | Stream ID (2), first channel (2) |
| 10 | Labels | Source | See below |
| 11 | Set | Controller | See below |

Bodies may be longer than this in later versions. Receivers ignore what follows.

### Leases

The **destination** decides what it plays, saves that, and keeps asking for it. The
**source** saves nothing. It sends its stream to those who asked lately.

- A destination sends **Lease** every 2 seconds, and the source answers with **Grant**. The
  lease ends 15 seconds after the last Lease. Then the source **must** stop sending.
- Without a Grant for 5 seconds, the destination starts again with Hello, at all addresses
  that the source may have. It goes on playing what still arrives.
- A destination also sends a Lease 0.2 seconds after it first got a Grant. If Hellos to
  several addresses were answered, this one settles which of them gets the audio.
- When its source is on a better network than the one in use, such as a cable instead of
  Wi-Fi, a destination **should** try a Hello there while the audio goes on, and move once
  that is answered. OSA tries after 3 seconds, and then at most every 30 seconds.
- A lease belongs to a destination of a device, not to an address. If that destination asks
  from another address, the audio goes there, and no longer to the old one.
- If two running programs say that they are the same destination of the same device, one
  computer is a copy of the other. The source keeps the first one, and answers the other with
  Duplicate.
- A source serves at most 4 destinations. It refuses a further one if its network would be
  more than 80% busy with a cable, or 40% with Wi-Fi. That also goes for a destination that
  moves to another network of the source. The lease then stays as it was.
- A source sends Grant without being asked when its session changes.
- A destination **must** only play media packets that come from the address and port that
  the Grant came from, with the right device, stream and session ID.

| Offset in Grant | Size | Field |
|---|---|---|
| 0 | 4 | Counter of the Lease that this answers, or 0 |
| 4 | 2 | Stream ID |
| 6 | 2 | Destination ID |
| 8 | 2 | Outcome |
| 10 | 2 | Seconds until the lease ends |
| 12 | 4 | Session ID of the audio, or 0 if there is none |
| 16 | 4 | Sample rate |
| 20 | 2 | Total channels |
| 22 | 2 | 1 if the audio device is running, or else 0 |
| 24 | 4 | The source's run ID |

### Outcomes

| Value | Name | Meaning |
|---|---|---|
| 0 | OK | |
| 1 | Unknown | There is no such stream or destination |
| 2 | Busy | It already serves as many destinations as it can |
| 3 | Changed | Somebody else changed the connection in the meantime |
| 4 | Locked | Nothing about the computer can be changed until somebody unlocks it |
| 5 | Manual | Its settings file decides what it plays |
| 6 | Protected | It leads into a mixing console, which has to be allowed there |
| 7 | Unsupported | This version cannot do that |
| 8 | Not saved | The connection could not be written to disk, and was not changed |
| 9 | Too slow | The network cannot carry another copy |
| 10 | Duplicate | Another computer with the same device ID is connected |

### Connect

| Offset | Size | Field |
|---|---|---|
| 0 | 2 | Destination ID |
| 2 | 2 | Length of the name |
| 4 | 4 | The revision of the destination that the controller has seen |
| 8 | 8 | Device ID of the source, or 0 to disconnect |
| 16 | 2 | Stream ID of the source |
| 18 | 2 | Number of channels in the patch |

The name of the source's computer follows, and then the **patch**. That has 2 bytes for each
channel of the destination: the channel of the source that it plays, where the first one is 0,
or `0xFFFF` for silence. Channels beyond its end are silent. An empty patch means that each
channel plays the one with the same number. All channels of a destination come from one source.

The destination **must** save the connection
before it answers with State. It **must** refuse with Changed if its revision is another one,
so that two people do not undo each other's work without noticing. If it already is connected
that way, with the same patch, it answers OK, since the first answer may have been lost. A new
patch for the same source **should** take effect without a gap in the audio.

### Set

| Offset | Size | Field |
|---|---|---|
| 0 | 2 | What to change |
| 2 | 2 | Which one |
| 4 | 2 | Value |

| What | Meaning | Which one | Value | What follows |
|---|---|---|---|---|
| 1 | The computer's name | 0 | 0 | The name |
| 2 | The lock | 0 | 1 to lock, 0 to unlock | |
| 3 | How long a destination holds audio | Destination ID | Milliseconds | |
| 4 | Names of channels | Stream ID | The first channel, from 0 | Names, as in Labels |

The program **must** save the change before it answers with State. The answer is Unsupported
for a value that it cannot use, such as a delay that is too short for its audio device. If
everything is that way already, the answer is OK.

While a computer is **locked**, it answers Locked to each Connect and Set that would change
something, except to the one that unlocks it. The lock is against accidents. It does not keep
out anybody who has the system code, because they can unlock it.

### Labels

Channels have names of at most 31 bytes, such as "Lead vocal". The computer that the channels
come from keeps them, so that everybody sees the same ones.

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | Counter of the packet that this answers |
| 4 | 4 | Revision of the names |
| 8 | 2 | Stream ID |
| 10 | 2 | The first channel, from 0 |
| 12 | 2 | Number of names |

The names follow, each after its length in 1 byte. A source sends as many as fit in the packet.
The controller asks for the rest, until it gets none. A channel without a name has an empty one.

### State

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | Counter of the packet that this answers |
| 4 | 2 | Outcome |
| 6 | 2 | Number of records |
| 8 | 4 | Run ID |

Each record has a kind (2 bytes), the length of what follows (2 bytes), and then:

| Kind | Name | Content |
|---|---|---|
| 1 | Name | The computer's name |
| 2 | Source | Stream ID (2), channels (2), flags (2, where 1 means running), reserved (2), sample rate (4), name |
| 3 | Destination | Destination ID (2), channels (2), status (2), outcome (2), revision (4), flags (2, where 1 means locked), stream ID (2) and device ID (8) of the source or 0, name of its computer |
| 4 | Listener | Stream ID (2), destination ID (2), device ID (8) of somebody who gets a stream |
| 5 | Patch | Destination ID (2), and its patch, as in Connect |
| 6 | Levels | 0 for a stream or 1 for a destination (2), its ID (2), and 1 byte for each of the first 256 channels |
| 7 | Health | See below |
| 8 | Program | Version (3 x 2), flags (2, where 1 means locked), revision of the channel names (4) |

Receivers skip kinds that they do not know. A program that does not send a Patch for a
destination cannot patch it.

A level is the highest one of the last second, in half decibels below full scale, where 255 is
complete silence.

| Offset in Health | Size | Field |
|---|---|---|
| 0 | 2 | Destination ID |
| 2 | 2 | How long it holds audio before playing it, in milliseconds |
| 4 | 2 | Flags, where 1 means that others can change this |
| 6 | 2 | The longest time without a packet in the last 10 seconds, in milliseconds |
| 8 | 4 | Packets received |
| 12 | 4 | Packets missing |
| 16 | 4 | Packets that came too late |
| 20 | 4 | Packets that came after asking again |
| 24 | 4 | Milliseconds of missing audio |
| 28 | 4 | Jumps, where it could not go on smoothly |
| 32 | 4 | Seconds played |
| 36 | 2 | The shortest time that it can hold audio, in milliseconds |
| 38 | 2 | Reserved |

The last 4 bytes may be missing, which means that the shortest time is not known. So does 0.
The counters start at 0 whenever the audio device of the destination does.

The status of a destination is 0 if it is not connected, 1 while it looks for its source, 2
while audio arrives, 3 if the source's device is not running, 4 if no audio arrives although
it should, 5 if the source refused (the outcome says why), 6 if its settings file decides, and
7 if its system code or connection cannot be read.

## Security

What the system code protects:

- Nobody without it can connect to a computer, change a connection, or make a source send
  audio anywhere.
- Nobody can use recordings of packets for that, or pass packets on from elsewhere.

What it does not protect:

- **Audio is neither encrypted nor signed.** Whoever can see the network can listen. Whoever
  can send packets with a false address on it can also disturb the audio. A mixing console's
  inputs will need signed audio before OSA sends any there.
- Everybody on the network can read the names of computers and channels, and everything else
  that the computers tell each other.
- Everyone who has the code can do everything. Giving a computer away means making a new
  code on the others.

A computer that never had a code accepts audio from anyone, one stream at a time. A
computer whose code cannot be read **must** accept none, so that damage never turns the
protection off.

So only use OSA on a network of your own.

## Test vectors

`docs/protocol/vectors` holds reference packets as hexadecimal text. The script
`docs/protocol/make_vectors.py` builds them from this document alone, without using the Rust
code.

## Why these choices

- **Our own format, not RTP or AES67.** AES67 needs network clock synchronization (PTP),
  which USB audio cannot follow directly. The audio layout matches AES67's 24-bit format,
  which leaves room for a bridge later.
- **Every packet describes itself.** A receiver can start in the middle of a stream, even
  without any control packets. The cost is about 5% more data at the recommended layout.
- **The destination asks, and the source forgets.** After a crash, a power cut or a pulled
  cable there is nothing to clean up: the audio stops by itself, and starts by itself. Only
  one computer knows what is connected, so two can never disagree.
- **Broadcasts, not mDNS.** Nothing else has to be installed or running, and it works on a
  single cable between two computers.
- **One port for everything.** A destination that asks for audio thereby opens its own
  firewall for it.
- **Asking again, not TCP.** TCP holds back all later audio until a lost packet is repaired.
  Here only the missing audio waits, and only for as long as it is useful.
- **Asking again, not repair data.** Losses on Wi-Fi came in clumps of whole milliseconds,
  which would take the repair data with them.
- **A 64-bit timestamp.** It never wraps in practice, so receivers need no special handling.
