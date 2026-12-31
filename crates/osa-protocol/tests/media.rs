//! Checks the code against the reference packets and every rejection rule.

use osa_protocol::*;

fn vector(name: &str) -> Vec<u8> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/protocol/vectors");
    let text = std::fs::read_to_string(format!("{folder}/{name}.hex")).unwrap();
    let bytes = text.split_whitespace();
    bytes.map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
}

fn encode(header: &Header, samples: &[i32]) -> Vec<u8> {
    let mut out = [0xAA; MAX_PACKET_LEN];
    let length = header.encode(samples, &mut out).unwrap();
    out[..length].to_vec()
}

/// Checks that a reference packet reads as expected and is rebuilt identically.
fn check(name: &str, header: Header, samples: &[i32]) {
    let bytes = vector(name);
    let packet = MediaPacket::parse(&bytes).unwrap();
    assert_eq!(packet.header, header);
    assert_eq!(packet.samples().collect::<Vec<_>>(), samples);
    assert_eq!(encode(&header, samples), bytes);
}

const GROUP: Header = Header {
    device_id: 0xA0B0_C0D0_E0F0_0010,
    session_id: 0xDEAD_BEEF,
    stream_id: 1,
    sequence: 5,
    sample_rate: 48_000,
    timestamp: 96,
    total_channels: 48,
    first_channel: 40,
    channels: 8,
    frames: 48,
    format: SampleFormat::Int24,
    resent: false,
};

#[test]
fn stereo_24_bit_vector() {
    let header = Header {
        device_id: 0x0102_0304_0506_0708,
        session_id: 0x1122_3344,
        stream_id: 7,
        sequence: u32::MAX,
        sample_rate: 48_000,
        timestamp: 0x1_0000_0002,
        total_channels: 2,
        first_channel: 0,
        channels: 2,
        frames: 3,
        format: SampleFormat::Int24,
        resent: false,
    };
    let samples = [0, 1, -1, 0x7F_FFFF, -0x80_0000, 0x12_3456].map(|s| s << 8);
    check("stereo-24bit", header, &samples);
}

#[test]
fn mono_32_bit_vector() {
    let header = Header {
        device_id: u64::MAX,
        session_id: 1,
        stream_id: 0,
        sequence: 0,
        sample_rate: 44_100,
        timestamp: 0,
        total_channels: 1,
        first_channel: 0,
        channels: 1,
        frames: 4,
        format: SampleFormat::Int32,
        resent: false,
    };
    check("mono-32bit", header, &[0, i32::MAX, i32::MIN, 0x0102_0304]);
}

#[test]
fn channel_group_vector() {
    let samples: Vec<i32> = (0..48)
        .flat_map(|frame| (40..48).map(move |channel| (channel * 1000 + frame) << 8))
        .collect();
    check("group-41-to-48", GROUP, &samples);
    assert_eq!(vector("group-41-to-48").len(), 1204);
}

#[test]
fn a_future_senders_additions_are_ignored() {
    let bytes = vector("future-extension");
    let packet = MediaPacket::parse(&bytes).unwrap();
    assert_eq!(packet.header.sample_rate, 96_000);
    assert_eq!(packet.samples().collect::<Vec<_>>(), [256 << 8, -256 << 8]);
}

#[test]
fn a_resent_packet_differs_only_in_its_flag() {
    let mut bytes = vector("stereo-24bit");
    let original = MediaPacket::parse(&bytes).unwrap().header;
    mark_resent(&mut bytes);
    assert_eq!(bytes, vector("resent"));
    let packet = MediaPacket::parse(&bytes).unwrap();
    let expected = Header {
        resent: true,
        ..original
    };
    assert_eq!(packet.header, expected);
    let samples: Vec<_> = packet.samples().collect();
    assert_eq!(encode(&expected, &samples), bytes);
    mark_resent(&mut []);
}

const RANGES: [SequenceRange; 2] = [
    SequenceRange {
        first: u32::MAX,
        count: 3,
    },
    SequenceRange {
        first: 100,
        count: 1,
    },
];

fn encode_request(ranges: &[SequenceRange]) -> Option<Vec<u8>> {
    let mut out = [0xAA; MAX_PACKET_LEN];
    let length = ResendRequest::encode(0x0102_0304_0506_0708, 0x1122_3344, 7, ranges, &mut out)?;
    Some(out[..length].to_vec())
}

#[test]
fn resend_request_vector() {
    let bytes = vector("resend-request");
    let request = ResendRequest::parse(&bytes).unwrap();
    let ids = (request.device_id, request.session_id, request.stream_id);
    assert_eq!(ids, (0x0102_0304_0506_0708, 0x1122_3344, 7));
    assert_eq!(request.ranges().collect::<Vec<_>>(), RANGES);
    assert_eq!(encode_request(&RANGES), Some(bytes));
}

#[test]
fn bad_resend_requests_are_rejected() {
    let good = vector("resend-request");
    let cases: &[(usize, &[u8], ParseError)] = &[
        (0, b"X", ParseError::NotOsa),
        (4, &[2], ParseError::Version(2)),
        (5, &[1], ParseError::PacketType(1)),
        (6, &[0, 20], ParseError::HeaderLength),
        (6, &[0, 26], ParseError::HeaderLength),
        (6, &[0, 44], ParseError::HeaderLength),
        (6, &[0, 28], ParseError::Ranges), // half a range left over
        (6, &[0, 40], ParseError::Ranges), // no ranges left
        (28, &[0, 0], ParseError::Ranges),
        (28, &[0x10, 0], ParseError::Ranges), // 4096, plus the other range
    ];
    for &(offset, change, expected) in cases {
        let mut bad = good.clone();
        bad[offset..offset + change.len()].copy_from_slice(change);
        let error = ResendRequest::parse(&bad).unwrap_err();
        assert_eq!(error, expected, "bytes {change:?} at {offset}");
    }
    for length in 0..good.len() {
        let result = ResendRequest::parse(&good[..length]);
        assert_eq!(result.is_ok(), length == 32, "cut to {length}");
    }
    // A longer header from the future is fine.
    let mut longer = good.clone();
    longer.splice(24..24, [0xEE; 4]);
    longer[7] = 28;
    let request = ResendRequest::parse(&longer).unwrap();
    assert_eq!(request.ranges().collect::<Vec<_>>(), RANGES);

    let range = |count| SequenceRange { first: 0, count };
    assert_eq!(encode_request(&[]), None);
    assert_eq!(encode_request(&[range(0)]), None);
    assert_eq!(encode_request(&[range(4097)]), None);
    assert_eq!(encode_request(&[range(1); 179]), None);
    let largest = encode_request(&[range(23); ResendRequest::MAX_RANGES]).unwrap();
    assert_eq!(largest.len(), 1448);
    assert!(ResendRequest::parse(&largest).is_ok());
}

#[test]
fn every_rejection_rule_works() {
    let good = vector("stereo-24bit");
    let cases: &[(usize, &[u8], ParseError)] = &[
        (0, b"X", ParseError::NotOsa),
        (4, &[2], ParseError::Version(2)),
        (5, &[9], ParseError::PacketType(9)),
        (6, &[0, 48], ParseError::HeaderLength),
        (6, &[0, 53], ParseError::HeaderLength),
        (6, &[0xFF, 0xFC], ParseError::HeaderLength),
        (6, &[0, 56], ParseError::AudioLength),
        (28, &[0, 0, 0, 0], ParseError::SampleRate),
        (28, &[0xFF; 4], ParseError::SampleRate),
        (32, &[0xFF; 8], ParseError::Timestamp),
        (40, &[0, 0], ParseError::Channels),
        (40, &[0, 1], ParseError::Channels),
        (40, &[4, 1], ParseError::Channels),
        (42, &[0, 1], ParseError::Channels),
        (42, &[0xFF, 0xFF], ParseError::Channels),
        (44, &[0, 0], ParseError::Channels),
        (46, &[0, 0], ParseError::Frames),
        (46, &[0, 4], ParseError::AudioLength),
        (46, &[0xFF, 0xFF], ParseError::AudioLength),
        (48, &[0], ParseError::SampleFormat(0)),
        (48, &[2], ParseError::AudioLength),
        (48, &[3], ParseError::SampleFormat(3)),
    ];
    for &(offset, change, expected) in cases {
        let mut bad = good.clone();
        bad[offset..offset + change.len()].copy_from_slice(change);
        let error = MediaPacket::parse(&bad).unwrap_err();
        assert_eq!(error, expected, "bytes {change:?} at {offset}");
    }

    for length in 0..good.len() {
        assert!(
            MediaPacket::parse(&good[..length]).is_err(),
            "cut to {length}"
        );
    }
    let too_long = [good.as_slice(), &[0]].concat();
    assert_eq!(
        MediaPacket::parse(&too_long).unwrap_err(),
        ParseError::AudioLength
    );
    let oversized = vec![0; MAX_PACKET_LEN + 1];
    assert_eq!(
        MediaPacket::parse(&oversized).unwrap_err(),
        ParseError::PacketSize
    );
}

#[test]
fn packets_that_receivers_would_reject_are_never_built() {
    let samples = [0; 8 * 48];
    let mut out = [0; MAX_PACKET_LEN];
    let mut header = GROUP;
    header.first_channel = 41;
    let error = EncodeError::Header(ParseError::Channels);
    assert_eq!(header.encode(&samples, &mut out), Err(error));

    header = GROUP;
    header.frames = 100;
    let error = EncodeError::Header(ParseError::PacketSize);
    assert_eq!(header.encode(&[0; 800], &mut out), Err(error));

    assert_eq!(
        GROUP.encode(&samples[1..], &mut out),
        Err(EncodeError::SampleCount)
    );
    assert_eq!(
        GROUP.encode(&samples, &mut [0; 1203]),
        Err(EncodeError::BufferSize)
    );
}

/// A small repeatable random number generator (xorshift64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

#[test]
fn damaged_and_random_packets_never_cause_a_panic() {
    let names = [
        "stereo-24bit",
        "mono-32bit",
        "group-41-to-48",
        "future-extension",
        "resend-request",
    ];
    let originals = names.map(vector);
    let mut random = Random(0x05A0_D10C_AFE1_2345);
    let mut accepted = 0;
    for round in 0..300_000 {
        let mut packet = originals[round % originals.len()].clone();
        for _ in 0..=random.below(4) {
            // Mostly damage the header, where the interesting fields are.
            let limit = if random.below(4) == 0 {
                packet.len()
            } else {
                packet.len().min(52)
            };
            packet[random.below(limit)] = random.next() as u8;
        }
        if random.below(4) == 0 {
            packet.truncate(random.below(packet.len() + 1));
        }
        if let Ok(request) = ResendRequest::parse(&packet) {
            let total: u32 = request.ranges().map(|r| u32::from(r.count)).sum();
            assert!((1..=ResendRequest::MAX_PACKETS).contains(&total));
        }
        if let Ok(parsed) = MediaPacket::parse(&packet) {
            accepted += 1;
            let header = parsed.header;
            let expected = usize::from(header.channels) * usize::from(header.frames);
            assert_eq!(parsed.samples().count(), expected);
            assert!(header.first_channel + header.channels <= header.total_channels);
        }
    }
    assert!(
        accepted > 1000,
        "damage to IDs and audio should still parse"
    );

    for _ in 0..100_000 {
        let noise: Vec<u8> = (0..random.below(200))
            .map(|_| random.next() as u8)
            .collect();
        assert!(MediaPacket::parse(&noise).is_err());
        assert!(ResendRequest::parse(&noise).is_err());
    }
}
