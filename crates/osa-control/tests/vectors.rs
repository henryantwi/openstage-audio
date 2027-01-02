//! Compares control packets with the reference ones, which were built without this code.

use std::net::SocketAddrV4;

use osa_control::{Key, SystemCode};
use osa_protocol::*;

fn vector(name: &str) -> Vec<u8> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/protocol/vectors");
    let text = std::fs::read_to_string(format!("{folder}/{name}.hex")).unwrap();
    let bytes = text.split_whitespace();
    bytes
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect()
}

fn key() -> Key {
    SystemCode::from_bytes(std::array::from_fn(|index| index as u8)).key()
}

fn address() -> SocketAddrV4 {
    "192.168.1.20:47802".parse().unwrap()
}

const DEVICE: u64 = 0x0102_0304_0506_0708;
const OTHER: u64 = 0xA0B0_C0D0_E0F0_0010;

#[test]
fn announcements_match_the_reference() {
    let key = key();
    let expected = Announcement {
        device_id: DEVICE,
        key_tag: key.tag,
        run_id: 0x5566_7788,
        address: address(),
        asking: true,
        leaving: false,
        sources: 1,
        sinks: 2,
        revision: 3,
        name: "Bühne 1".into(),
    };
    let packet = vector("announcement");
    let (announcement, signed) = Announcement::parse(&packet).unwrap();
    assert!(key.is_signed(signed));
    assert_eq!(announcement, expected);
    assert_eq!(expected.encode(|content| key.sign(content)), Some(packet));

    let expected = Announcement {
        key_tag: 0,
        asking: false,
        leaving: true,
        name: String::new(),
        ..expected
    };
    let packet = vector("announcement-unsigned");
    let (announcement, signed) = Announcement::parse(&packet).unwrap();
    assert!(!key.is_signed(signed));
    assert_eq!(announcement, expected);
    assert_eq!(expected.encode(|_| [0; 16]), Some(packet));
}

#[test]
fn control_packets_match_the_reference() {
    let source = Some(StreamRef {
        device_id: OTHER,
        stream_id: 0,
    });
    let (stream_id, sink_id) = (0, 1);
    let connect = |source, expected_revision, name: &str| {
        Message::Connect(Connect {
            sink_id,
            expected_revision,
            source,
            name: name.into(),
            patch: Vec::new(),
        })
    };
    let run_id = 0x99AA_BBCC;
    let state = Message::State {
        request: 4,
        outcome: Outcome::Changed,
        run_id,
        records: vec![
            Record::Name("Stage".into()),
            Record::Source {
                stream_id,
                channels: 48,
                running: true,
                sample_rate: 48_000,
                name: "console".into(),
            },
            Record::Sink(SinkRecord {
                sink_id,
                channels: 2,
                status: SinkStatus::Refused,
                reason: Outcome::Busy,
                locked: true,
                revision: 7,
                wanted: source,
                wanted_name: "Studio".into(),
            }),
            Record::Listener {
                stream_id,
                sink_id,
                device_id: OTHER,
            },
        ],
    };
    let grant = Message::Grant(Grant {
        request: 1,
        stream_id,
        sink_id,
        outcome: Outcome::Ok,
        seconds: 15,
        session_id: 0x1122_3344,
        sample_rate: 48_000,
        channels: 48,
        running: true,
        run_id,
    });
    let lease = Message::Lease {
        stream_id,
        sink_id,
        run_id: 0x5566_7788,
    };
    let patched = match connect(source, 7, "Studio") {
        Message::Connect(connect) => Message::Connect(Connect {
            patch: vec![4, SILENT, 0],
            ..connect
        }),
        other => other,
    };
    let labels = |labels: &[&str]| labels.iter().map(|&label| label.into()).collect();
    let received_labels = Message::Labels {
        request: 9,
        stream_id,
        revision: 0x1234_5678,
        first: 32,
        labels: labels(&["Kick", "", "B\u{fc}hne"]),
    };
    let set_labels = Setting::Labels {
        stream_id,
        first: 7,
        labels: labels(&["Vocal", "Bass DI"]),
    };
    let details = Message::State {
        request: 6,
        outcome: Outcome::Ok,
        run_id,
        records: vec![
            Record::Patch {
                sink_id,
                patch: vec![4, SILENT, 0],
            },
            Record::Levels {
                of: LevelsOf::Stream(0),
                levels: vec![0, 40, NO_LEVEL],
            },
            Record::Levels {
                of: LevelsOf::Sink(1),
                levels: vec![12],
            },
            Record::Health(Health {
                sink_id,
                delay_ms: 200,
                adjustable: true,
                least_delay_ms: 20,
                longest_pause_ms: 311,
                received: 1000,
                missing: 7,
                late: 6,
                recovered: 5,
                silent_ms: 40,
                jumps: 3,
                played_seconds: 60,
            }),
            Record::Program(Program {
                version: [1, 2, 3],
                locked: true,
                labels_revision: 0x1234_5678,
            }),
        ],
    };
    let delay = Setting::Delay {
        sink_id,
        delay_ms: 350,
    };
    let get_labels = Message::GetLabels {
        stream_id,
        first: 32,
    };
    let key = key();
    for (name, counter, expected) in [
        ("hello", 0, Message::Hello),
        ("welcome", 0, Message::Welcome),
        ("lease", 1, lease),
        ("grant", 2, grant),
        ("release", 3, Message::Release { stream_id, sink_id }),
        ("get-state", 4, Message::GetState),
        ("state", 5, state),
        ("connect", 6, connect(source, 7, "Studio")),
        ("disconnect", 7, connect(None, 8, "")),
        ("connect-patched", 8, patched),
        ("get-labels", 9, get_labels),
        ("labels", 10, received_labels),
        ("set-name", 11, Message::Set(Setting::Name("Stage".into()))),
        ("set-locked", 12, Message::Set(Setting::Locked(true))),
        ("set-delay", 13, Message::Set(delay)),
        ("set-labels", 14, Message::Set(set_labels)),
        ("state-details", 15, details),
    ] {
        let packet = vector(&format!("control-{name}"));
        let (envelope, message, signed) = Message::parse(&packet).unwrap();
        assert!(key.is_signed(signed), "{name}");
        assert_eq!(message, expected, "{name}");
        let expected_envelope = Envelope {
            from_device: DEVICE,
            to_device: OTHER,
            key_tag: key.tag,
            counter,
            from_nonce: 0x1111_1111_1111_1111,
            to_nonce: if name == "hello" {
                0
            } else {
                0x2222_2222_2222_2222
            },
            to_address: address(),
        };
        assert_eq!(envelope, expected_envelope, "{name}");
        // The record of an unknown kind is left out when it is built again.
        if name != "state" {
            let built = expected.encode(&envelope, |content| key.sign(content));
            assert_eq!(built, Some(packet), "{name}");
        }
    }
}

#[test]
fn damaged_packets_are_refused_and_never_crash() {
    let names = [
        "announcement",
        "control-state",
        "control-connect",
        "control-grant",
        "control-connect-patched",
        "control-labels",
        "control-set-labels",
        "control-state-details",
    ];
    for name in names {
        let packet = vector(name);
        let key = key();
        let is_fine = |packet: &[u8]| {
            let signed = Message::parse(packet).map(|(_, _, signed)| signed);
            let signed = signed.or_else(|_| Announcement::parse(packet).map(|(_, signed)| signed));
            signed.is_ok_and(|signed| key.is_signed(signed))
        };
        assert!(is_fine(&packet));
        for length in 0..packet.len() {
            assert!(!is_fine(&packet[..length]), "{name}, {length} bytes");
        }
        for bit in 0..packet.len() * 8 {
            let mut damaged = packet.clone();
            damaged[bit / 8] ^= 1 << (bit % 8);
            assert!(!is_fine(&damaged), "{name}, bit {bit}");
        }
        // Lengths inside that lead out of the packet, behind a right signature.
        for at in 64..packet.len().saturating_sub(17) {
            let mut content = packet[..packet.len() - 16].to_vec();
            content[at..at + 2].fill(0xFF);
            let mac = key.sign(&content);
            content.extend(mac);
            let _ = (
                Message::parse(&content).is_ok(),
                Announcement::parse(&content).is_ok(),
            );
        }
    }
}
