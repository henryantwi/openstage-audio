"""Builds the reference packets described in docs/protocol.md.

Deliberately independent of the Rust code, so each checks the other.
"""
import hashlib
import hmac
import ipaddress
import pathlib
import struct

FOLDER = pathlib.Path(__file__).parent / "vectors"


def packet(*, device, session, stream, sequence, rate, timestamp, total, first, channels,
           frames, fmt, samples, flags=0, reserved=b"\0\0\0", extra=b""):
    header = struct.pack(
        ">4sBBHQIHHIIQHHHHB3s",
        b"OSAP", 1, 1, 52 + len(extra), device, session, stream, flags, sequence, rate,
        timestamp, total, first, channels, frames, fmt, reserved)
    assert len(header) == 52 and len(samples) == channels * frames
    width = {1: 3, 2: 4}[fmt]
    return header + extra + b"".join(s.to_bytes(width, "big", signed=True) for s in samples)


def resend_request(*, device, session, stream, ranges):
    header = struct.pack(">4sBBHQIHH", b"OSAP", 1, 2, 24, device, session, stream, 0)
    assert len(header) == 24
    return header + b"".join(struct.pack(">IHH", first, count, 0) for first, count in ranges)


# A system code: 80 bits that every computer of a system shares.
CODE = bytes(range(10))


def hmac_sha256(key, text):
    return hmac.new(key, text, hashlib.sha256).digest()


KEY = hmac_sha256(CODE, b"OSA control 1")
TAG = max(1, int.from_bytes(hmac_sha256(CODE, b"OSA tag 1")[:4], "big"))


def sign(packet):
    return packet + hmac_sha256(KEY, packet)[:16]


def address(text):
    ip, port = text.split(":")
    return ipaddress.IPv4Address(ip).packed + struct.pack(">H", int(port))


def announcement(*, device, run, at, flags, sources, sinks, revision, name, signed=True):
    packet = (struct.pack(">4sBBHQII", b"OSAP", 1, 3, 40, device, TAG if signed else 0, run)
              + address(at) + struct.pack(">HHHI", flags, sources, sinks, revision))
    assert len(packet) == 40
    packet += name.encode()
    return sign(packet) if signed else packet + bytes(16)


def control(kind, body=b"", *, counter, to_nonce=0x2222222222222222,
            sender=0x0102030405060708, receiver=0xA0B0C0D0E0F00010):
    packet = (struct.pack(">4sBBHQQIIQQ", b"OSAP", 1, 4, 64, sender, receiver, TAG, counter,
                          0x1111111111111111, to_nonce)
              + address("192.168.1.20:47802") + struct.pack(">H8x", kind))
    assert len(packet) == 64
    return sign(packet + body)


def record(kind, body):
    return struct.pack(">HH", kind, len(body)) + body


def labels(*names):
    """Each name after one byte with its length."""
    names = [name.encode() for name in names]
    return struct.pack(">H", len(names)) + b"".join(bytes([len(n)]) + n for n in names)


STEREO = dict(
    device=0x0102030405060708, session=0x11223344, stream=7, sequence=0xFFFFFFFF,
    rate=48000, timestamp=0x0000000100000002, total=2, first=0, channels=2, frames=3,
    fmt=1, samples=[0, 1, -1, 0x7FFFFF, -0x800000, 0x123456])

VECTORS = {
    # Two channels, three frames, including the extreme sample values.
    "stereo-24bit": packet(**STEREO),
    # The same packet, sent again.
    "resent": packet(**STEREO, flags=1),
    # Asks for packets 4294967295, 0, 1 and 100 of that stream.
    "resend-request": resend_request(
        device=0x0102030405060708, session=0x11223344, stream=7,
        ranges=[(0xFFFFFFFF, 3), (100, 1)]),
    "mono-32bit": packet(
        device=0xFFFFFFFFFFFFFFFF, session=1, stream=0, sequence=0, rate=44100, timestamp=0,
        total=1, first=0, channels=1, frames=4, fmt=2,
        samples=[0, 0x7FFFFFFF, -0x80000000, 0x01020304]),
    # The last group of the recommended 48-channel layout. Sample = channel * 1000 + frame.
    "group-41-to-48": packet(
        device=0xA0B0C0D0E0F00010, session=0xDEADBEEF, stream=1, sequence=5, rate=48000,
        timestamp=96, total=48, first=40, channels=8, frames=48, fmt=1,
        samples=[c * 1000 + f for f in range(48) for c in range(40, 48)]),
    # From a future sender: a longer header, with unknown flags and reserved bytes set.
    "future-extension": packet(
        device=1, session=2, stream=3, sequence=4, rate=96000, timestamp=5, total=1, first=0,
        channels=1, frames=2, fmt=1, samples=[256, -256], flags=0x8000,
        reserved=b"\x01\x02\x03", extra=b"newfield"),
    # A computer with stream 0 and destination 1, which asks who else is there.
    "announcement": announcement(
        device=0x0102030405060708, run=0x55667788, at="192.168.1.20:47802", flags=1,
        sources=0b01, sinks=0b10, revision=3, name="Bühne 1"),
    # The same computer before it has a system code, when it closes.
    "announcement-unsigned": announcement(
        device=0x0102030405060708, run=0x55667788, at="192.168.1.20:47802", flags=2,
        sources=0b01, sinks=0b10, revision=3, name="", signed=False),
    "control-hello": control(1, counter=0, to_nonce=0),
    "control-welcome": control(2, counter=0),
    # Asks for stream 0 on behalf of destination 1.
    "control-lease": control(3, struct.pack(">HHI", 0, 1, 0x55667788), counter=1),
    "control-grant": control(4, struct.pack(
        ">IHHHHIIHHI", 1, 0, 1, 0, 15, 0x11223344, 48000, 48, 1, 0x99AABBCC), counter=2),
    "control-release": control(5, struct.pack(">HH", 0, 1), counter=3),
    "control-get-state": control(6, counter=4),
    # One record of each kind, and one of a kind that does not exist yet.
    "control-state": control(7, struct.pack(">IHHI", 4, 3, 5, 0x99AABBCC)
        + record(1, b"Stage")
        + record(2, struct.pack(">HHHHI", 0, 48, 1, 0, 48000) + b"console")
        + record(3, struct.pack(">HHHHIHHQ", 1, 2, 5, 2, 7, 1, 0, 0xA0B0C0D0E0F00010)
                 + b"Studio")
        + record(99, b"future")
        + record(4, struct.pack(">HHQ", 0, 1, 0xA0B0C0D0E0F00010)), counter=5),
    "control-connect": control(8, struct.pack(
        ">HHIQHH", 1, 6, 7, 0xA0B0C0D0E0F00010, 0, 0) + b"Studio", counter=6),
    "control-disconnect": control(8, struct.pack(">HHIQHH", 1, 0, 8, 0, 0, 0), counter=7),
    # Destination channel 1 plays channel 5, channel 2 nothing and channel 3 channel 1.
    "control-connect-patched": control(8, struct.pack(
        ">HHIQHH", 1, 6, 7, 0xA0B0C0D0E0F00010, 0, 3) + b"Studio"
        + struct.pack(">HHH", 4, 0xFFFF, 0), counter=8),
    "control-get-labels": control(9, struct.pack(">HH", 0, 32), counter=9),
    "control-labels": control(10, struct.pack(">IIHH", 9, 0x12345678, 0, 32)
        + labels("Kick", "", "Bühne"), counter=10),
    "control-set-name": control(11, struct.pack(">HHH", 1, 0, 0) + b"Stage", counter=11),
    "control-set-locked": control(11, struct.pack(">HHH", 2, 0, 1), counter=12),
    "control-set-delay": control(11, struct.pack(">HHH", 3, 1, 350), counter=13),
    "control-set-labels": control(11, struct.pack(">HHH", 4, 0, 7)
        + labels("Vocal", "Bass DI"), counter=14),
    # What newer programs add to their state.
    "control-state-details": control(7, struct.pack(">IHHI", 6, 0, 5, 0x99AABBCC)
        + record(5, struct.pack(">HHHH", 1, 4, 0xFFFF, 0))
        + record(6, struct.pack(">HH", 0, 0) + bytes([0, 40, 255]))
        + record(6, struct.pack(">HH", 1, 1) + bytes([12]))
        + record(7, struct.pack(">HHHHIIIIIIIHH", 1, 200, 1, 311, 1000, 7, 6, 5, 40, 3, 60, 20, 0))
        + record(8, struct.pack(">HHHHI", 1, 2, 3, 1, 0x12345678)), counter=15),
}

if __name__ == "__main__":
    FOLDER.mkdir(exist_ok=True)
    for name, data in VECTORS.items():
        text = "\n".join(data[i:i + 16].hex(" ") for i in range(0, len(data), 16)) + "\n"
        (FOLDER / f"{name}.hex").write_text(text, encoding="ascii", newline="\n")
        print(f"{name}: {len(data)} bytes")
