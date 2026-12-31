"""Builds the reference packets described in docs/protocol.md.

Deliberately independent of the Rust code, so each checks the other.
"""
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
}

if __name__ == "__main__":
    FOLDER.mkdir(exist_ok=True)
    for name, data in VECTORS.items():
        text = "\n".join(data[i:i + 16].hex(" ") for i in range(0, len(data), 16)) + "\n"
        (FOLDER / f"{name}.hex").write_text(text, encoding="ascii", newline="\n")
        print(f"{name}: {len(data)} bytes")
