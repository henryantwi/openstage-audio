//! Loses packets in a simulated network, and checks what asking again recovers.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use osa_protocol::{MediaPacket, ResendRequest, SampleFormat, SequenceRange};
use osa_test_signal::tone;
use osa_transport::*;

const RATE: f64 = 48_000.0;
const CHANNELS: usize = 48;
/// Packets in one millisecond.
const GROUPS: u32 = 6;

struct Random(u64);

impl Random {
    /// From 0 to 1.
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1_u64 << 53) as f64
    }
}

#[derive(Clone, Copy)]
struct Simulation {
    seconds: f64,
    delay: f64,
    /// Frames the DAW asks for at a time.
    block: usize,
    /// Seconds each way.
    latency: f64,
    /// Added to every sequence number, to test wrapping around.
    first_sequence: u32,
    /// Whether a packet sent at this time is lost. Requests can be lost too.
    lose: fn(f64, &mut Random) -> bool,
    ask: bool,
    /// Picks which packets are lost at random. Not 0.
    seed: u64,
    /// Packets per second the network can carry, and how many it can hold.
    capacity: f64,
    queue: f64,
}

const TYPICAL: Simulation = Simulation {
    seconds: 10.0,
    delay: 0.1,
    block: 256,
    latency: 0.0025,
    first_sequence: 0,
    lose: |_, _| false,
    ask: true,
    seed: 1,
    capacity: f64::INFINITY,
    queue: f64::INFINITY,
};

#[derive(Debug)]
struct Result {
    /// Milliseconds with at least one channel missing.
    silent_ms: f64,
    lost: u64,
    asked: u64,
    recovered: u64,
    resent: u64,
    jumps: u64,
    paused: bool,
}

/// A network link that drops packets once its queue is full.
struct Link {
    free_at: f64,
    capacity: f64,
    queue: f64,
}

impl Link {
    fn send(&mut self, now: f64) -> Option<f64> {
        if (self.free_at - now) * self.capacity > self.queue {
            return None;
        }
        self.free_at = self.free_at.max(now) + 1.0 / self.capacity;
        Some(self.free_at)
    }
}

fn run(sim: Simulation) -> Result {
    let config = StreamConfig {
        device_id: 1,
        session_id: 1,
        stream_id: 0,
        sample_rate: RATE as u32,
        channels: CHANNELS as u16,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    };
    let wave: Vec<Vec<i32>> = (0..480)
        .map(|f| (0..CHANNELS).map(|c| tone(c, f, 48_000) & !0xFF).collect())
        .collect();
    let mut packetizer = Packetizer::new(config);
    let mut resender = Resender::new(&config);
    let mut asked = ResendQueue::default();
    let mut requester = Requester::for_player(sim.delay - sim.block as f64 / RATE, 48_000);
    let mut player = Player::new(CHANNELS, RATE as u32, sim.delay);
    let mut random = Random(sim.seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut link = Link {
        free_at: 0.0,
        capacity: sim.capacity,
        queue: sim.queue,
    };
    // Datagrams on their way, soonest first, in nanoseconds. The counter keeps
    // those that arrive together in order.
    let mut audio = BinaryHeap::new();
    let mut requests = BinaryHeap::new();
    let mut count = 0_u64;
    let mut resent = 0;
    let mut out = vec![0; sim.block * CHANNELS];
    let mut played: Vec<i32> = Vec::new();
    let mut next_render = 0.0;
    let nanoseconds = |seconds: f64| (seconds * 1e9) as u64;

    for block in 0..(sim.seconds * 1000.0) as u64 {
        let now = block as f64 / 1000.0;
        while requests
            .peek()
            .is_some_and(|Reverse((t, ..)): &Reverse<(u64, u64, Vec<u8>)>| *t <= nanoseconds(now))
        {
            let Reverse((_, _, request)) = requests.pop().unwrap();
            assert!(resender.request(&mut asked, &request));
        }
        let mut travel = |packet: &[u8]| {
            count += 1;
            if !(sim.lose)(now, &mut random)
                && let Some(leaves) = link.send(now)
            {
                let arrival = nanoseconds(leaves + sim.latency);
                audio.push(Reverse((arrival, count, packet.to_vec())));
            }
        };
        let samples: Vec<i32> = (block * 48..(block + 1) * 48)
            .flat_map(|frame| wave[frame as usize % 480].iter().copied())
            .collect();
        packetizer
            .send_block(&samples, |packet| {
                let mut packet = packet.to_vec();
                let sequence = u32::from_be_bytes(packet[24..28].try_into().unwrap());
                let sequence = sequence.wrapping_add(sim.first_sequence);
                packet[24..28].copy_from_slice(&sequence.to_be_bytes());
                travel(&packet);
                resender.store(sequence, &packet);
            })
            .unwrap();
        resent += resender.resend(&mut asked, GROUPS as usize * 3 / 2, &mut travel) as u64;

        // Everything that happens at the receiver before the next block.
        let end = now + 0.001;
        loop {
            let arrival = match audio.peek() {
                Some(Reverse((t, ..))) => *t as f64 / 1e9,
                None => f64::INFINITY,
            };
            let time = arrival.min(next_render);
            if time >= end {
                break;
            }
            if next_render <= arrival {
                player.render(time, &mut out);
                played.extend_from_slice(&out);
                next_render += sim.block as f64 / (RATE * player.speed());
                continue;
            }
            let Reverse((_, _, packet)) = audio.pop().unwrap();
            player.receive(&packet, time);
            assert!(requester.receive(&packet, time));
            if sim.ask {
                requester.poll(time, |request| {
                    count += 1;
                    if !(sim.lose)(time, &mut random) {
                        let arrival = nanoseconds(time + sim.latency);
                        requests.push(Reverse((arrival, count, request.to_vec())));
                    }
                });
            }
        }
    }

    let stats = player.stats();
    let asked = requester.stats();
    if stats.jumps.load(Relaxed) == 0 {
        check(&played, &wave);
    }
    Result {
        silent_ms: stats.silent_frames.load(Relaxed) as f64 / 48.0,
        lost: stats.lost.load(Relaxed),
        asked: asked.asked.load(Relaxed),
        recovered: asked.recovered.load(Relaxed),
        resent,
        jumps: stats.jumps.load(Relaxed),
        paused: asked.paused.load(Relaxed),
    }
}

/// Checks that every sample is either silent or exactly what was sent.
fn check(played: &[i32], wave: &[Vec<i32>]) {
    let frames = played.as_chunks::<CHANNELS>().0;
    let first = frames
        .iter()
        .position(|f| f.iter().all(|&s| s != 0))
        .unwrap();
    let start = (0..480).find(|&p| wave[p] == frames[first]).unwrap();
    for (n, frame) in frames[first..].iter().enumerate() {
        for (sample, right) in frame.iter().zip(&wave[(start + n) % 480]) {
            assert!(
                *sample == 0 || sample == right,
                "wrong sample {n} frames in"
            );
        }
    }
}

#[test]
fn a_perfect_network_causes_no_requests() {
    let result = run(TYPICAL);
    assert_eq!((result.asked, result.resent), (0, 0), "{result:?}");
    assert_eq!(result.silent_ms, 0.0);
}

#[test]
fn dropouts_like_the_ones_on_wifi_are_repaired() {
    // Clumps from 1 to 60 ms, every half second.
    let lose = |time: f64, _: &mut Random| time > 0.5 && time % 0.5 < 0.001 + time * 0.006;
    let without = run(Simulation {
        lose,
        ask: false,
        ..TYPICAL
    });
    assert!(without.silent_ms > 400.0, "{without:?}");
    let result = run(Simulation { lose, ..TYPICAL });
    assert_eq!((result.silent_ms, result.lost), (0.0, 0), "{result:?}");
    // Each lost packet is sent again about once, not several times.
    assert!(result.resent < result.asked * 11 / 10, "{result:?}");
}

#[test]
fn random_loss_in_both_directions_is_repaired() {
    let result = run(Simulation {
        seconds: 20.0,
        lose: |time, random| time > 0.1 && random.next() < 0.01,
        ..TYPICAL
    });
    assert!(result.asked > 1000, "{result:?}");
    assert_eq!(result.silent_ms, 0.0, "{result:?}");

    // Without asking, this much loss leaves gaps in a quarter of the audio.
    let result = run(Simulation {
        lose: |time, random| time > 0.1 && random.next() < 0.05,
        ..TYPICAL
    });
    assert!(result.asked > 2000, "{result:?}");
    assert!(result.silent_ms < 15.0, "{result:?}");
}

#[test]
fn dropouts_that_also_lose_requests_leave_time_to_ask_again() {
    let silent = |seed| {
        let result = run(Simulation {
            lose: |time, random| time > 0.5 && (time % 0.5 < 0.04 || random.next() < 0.01),
            latency: 0.0005,
            seed,
            ..TYPICAL
        });
        assert!(result.asked > 4000, "{result:?}");
        assert!(result.resent < result.asked * 21 / 20, "{result:?}");
        result.silent_ms
    };
    // Being too patient after a dropout made this about 2.5 ms a run.
    let total: f64 = (1..=6).map(silent).sum();
    println!("{total} ms silent in 6 runs");
    assert!(total <= 6.0, "{total}");
}

#[test]
fn packets_waiting_to_be_resent_are_not_asked_for_again() {
    // Resending takes a while after a long dropout, or on a nearly full network.
    // Asking again too early would waste credit and room.
    for (name, sim, most) in [
        (
            "long dropouts",
            Simulation {
                delay: 0.4,
                latency: 0.01,
                lose: |t, random| t > 0.5 && (t % 2.0 < 0.2 || random.next() < 0.02),
                ..TYPICAL
            },
            3.0,
        ),
        (
            "little room",
            Simulation {
                delay: 0.05,
                capacity: 1.15 * 6000.0,
                queue: 600.0,
                lose: |t, random| t > 0.5 && (t % 0.5 < 0.02 || random.next() < 0.02),
                ..TYPICAL
            },
            100.0,
        ),
    ] {
        for seed in 1..=3 {
            let result = run(Simulation { seed, ..sim });
            println!("{name}: {result:?}");
            assert!(result.silent_ms <= most, "{name}: {result:?}");
            assert!(result.resent < result.asked * 11 / 10, "{name}: {result:?}");
        }
    }
}

#[test]
fn long_delays_repair_long_dropouts() {
    for (delay, lose) in [
        (
            0.3,
            (|t, _| (5.0..5.25).contains(&t)) as fn(f64, &mut Random) -> bool,
        ),
        (0.5, |t, _| (5.0..5.4).contains(&t)),
    ] {
        let result = run(Simulation {
            delay,
            lose,
            ..TYPICAL
        });
        assert_eq!(result.silent_ms, 0.0, "{result:?}");
    }
}

#[test]
fn requests_work_when_sequence_numbers_wrap_around() {
    let result = run(Simulation {
        seconds: 3.0,
        lose: |time, _| time > 0.5 && time % 0.1 < 0.01,
        first_sequence: u32::MAX - 6 * 1003, // in the middle of a dropout
        ..TYPICAL
    });
    assert_eq!((result.silent_ms, result.lost), (0.0, 0), "{result:?}");
}

#[test]
fn slow_round_trips_do_not_cause_repeated_requests_for_long() {
    let result = run(Simulation {
        seconds: 30.0,
        delay: 0.2,
        latency: 0.03,
        lose: |time, _| time > 0.5 && time % 0.5 < 0.05,
        ..TYPICAL
    });
    assert_eq!(result.silent_ms, 0.0, "{result:?}");
    assert!(result.resent < result.asked * 5 / 4, "{result:?}");
}

#[test]
fn short_delays_work_on_a_fast_network() {
    for (delay, block) in [(0.015, 64), (0.02, 128), (0.05, 256)] {
        let result = run(Simulation {
            delay,
            block,
            latency: 0.0002,
            lose: |time, _| time > 0.1 && time % 0.1 < 0.001,
            ..TYPICAL
        });
        assert_eq!(result.silent_ms, 0.0, "{delay}: {result:?}");
    }
}

#[test]
fn dropouts_longer_than_the_delay_are_partly_repaired() {
    for (delay, block, dropout, most) in [
        (0.1, 256, 0.1, 40.0),
        (0.1, 256, 0.12, 70.0),
        (0.2, 1024, 0.2, 60.0),
        (0.2, 2048, 0.17, 40.0),
    ] {
        // Functions cannot capture, so pick the matching one.
        let lose: fn(f64, &mut Random) -> bool = match (dropout * 100.0) as u32 {
            10 => |t, _| (5.0..5.1).contains(&t),
            12 => |t, _| (5.0..5.12).contains(&t),
            20 => |t, _| (5.0..5.2).contains(&t),
            _ => |t, _| (5.0..5.17).contains(&t),
        };
        let result = run(Simulation {
            delay,
            block,
            lose,
            ..TYPICAL
        });
        println!("{dropout} s dropout, {delay} s delay, {block} frames: {result:?}");
        assert!(result.silent_ms <= most, "{result:?}");
        assert_eq!(result.jumps, 0);
    }
}

#[test]
fn asking_stops_when_answers_are_always_too_late() {
    let result = run(Simulation {
        seconds: 30.0,
        latency: 0.06, // so the round trip is longer than the delay
        lose: |time, random| time > 0.1 && random.next() < 0.2,
        ..TYPICAL
    });
    assert!(result.paused, "{result:?}");
    assert_eq!(result.recovered, 0);
    // The network carried 180,000 packets.
    assert!(result.resent < 20_000, "{result:?}");
}

#[test]
fn asking_starts_again_after_a_pause() {
    let lose = |time: f64, random: &mut Random| match time {
        ..0.1 => false,
        ..5.0 => random.next() < 0.8,
        ..20.0 => false,
        _ => time % 0.5 < 0.03,
    };
    let after = |seconds| {
        run(Simulation {
            seconds,
            lose,
            ..TYPICAL
        })
    };
    let (bad, quiet, end) = (after(5.0), after(20.0), after(30.0));
    assert!(bad.paused && !end.paused, "{bad:?} {end:?}");
    assert_eq!(
        quiet.silent_ms, end.silent_ms,
        "later dropouts are repaired"
    );
}

#[test]
fn an_old_loss_does_not_make_a_long_dropout_look_hopeless() {
    let sim = Simulation {
        latency: 0.0055,
        lose: |time, _| (5.0..5.12).contains(&time) || time > 5.3 && time % 0.3 < 0.01,
        ..TYPICAL
    };
    let without = run(sim);
    let with = run(Simulation {
        lose: |time, _| {
            (1.0..1.001).contains(&time)
                || (5.0..5.12).contains(&time)
                || time > 5.3 && time % 0.3 < 0.01
        },
        ..sim
    });
    assert!(without.silent_ms < 60.0, "{without:?}");
    assert!(with.silent_ms <= without.silent_ms + 2.0, "{with:?}");
}

#[test]
fn a_receiver_still_asks_after_the_sender_pauses() {
    let config = StreamConfig {
        device_id: 1,
        session_id: 1,
        stream_id: 0,
        sample_rate: 48_000,
        channels: 48,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    };
    let mut sender = StreamSender::new(config);
    let mut asked = ResendQueue::default();
    let mut receiver = StreamReceiver::new();
    let mut requester = Requester::for_receiver();
    let epoch = std::time::Instant::now();
    let mut missing = 0;
    let mut requests: Vec<Vec<u8>> = Vec::new();
    for n in 0..3000 {
        // The sender stands still for 400 ms, without skipping any audio.
        let now = f64::from(n) / 1000.0 + if n >= 1000 { 0.4 } else { 0.0 };
        let mut arrived = Vec::new();
        let lost = n % 200 >= 195;
        let block = [256; 48 * 48];
        let fresh = sender.send_block(&block, |p| {
            if !lost {
                arrived.push(p.to_vec())
            }
        });
        fresh.unwrap();
        for request in requests.drain(..) {
            assert!(sender.request(&mut asked, &request));
        }
        sender.resend(&mut asked, |p| arrived.push(p.to_vec()));
        for packet in arrived {
            let time = epoch + std::time::Duration::from_secs_f64(now);
            receiver.handle(&packet, time, |audio| {
                missing += audio.present.iter().filter(|&&p| !p).count();
            });
            assert!(requester.receive(&packet, now));
            requester.poll(now, |request| requests.push(request.to_vec()));
        }
    }
    assert_eq!(missing, 0);
    assert!(receiver.report().resent > 300);
}

#[test]
fn streams_the_player_ignores_are_not_followed() {
    let packet = |device_id, sample_rate| {
        let mut bytes = Vec::new();
        Packetizer::new(StreamConfig {
            device_id,
            session_id: 1,
            stream_id: 0,
            sample_rate,
            channels: 1,
            frames_per_packet: 48,
            format: SampleFormat::Int24,
        })
        .send_block(&[0; 48], |packet| bytes = packet.to_vec())
        .unwrap();
        bytes
    };
    let mut requester = Requester::for_player(0.1, 48_000);
    assert!(!requester.receive(&packet(1, 44_100), 0.0));
    assert!(requester.receive(&packet(2, 48_000), 0.1));
    assert!(!requester.receive(&packet(3, 48_000), 0.2), "one at a time");
}

#[test]
fn asking_does_not_make_a_congested_network_much_worse() {
    // A network just below what the stream needs is left out. There, any extra
    // traffic turns occasional gaps into frequent ones.
    std::thread::scope(|scope| {
        for capacity in [0.3, 0.7, 0.9, 1.05] {
            for queue_seconds in [0.05, 0.5] {
                let sim = Simulation {
                    seconds: 15.0,
                    delay: 0.2,
                    capacity: capacity * 6000.0,
                    queue: queue_seconds * 6000.0,
                    lose: |time, _| time % 1.0 < 0.01 && time > 1.0,
                    ..TYPICAL
                };
                scope.spawn(move || {
                    let without = run(Simulation { ask: false, ..sim }).silent_ms;
                    let with = run(sim);
                    println!(
                        "{capacity} of the capacity needed, {queue_seconds} s queue: \
                         {without:.0} ms silent without asking, {:.0} with",
                        with.silent_ms
                    );
                    assert!(with.silent_ms <= without * 1.1 + 50.0, "{with:?}");
                });
            }
        }
    });
}

#[test]
fn a_restarted_sender_is_asked_under_its_new_session() {
    let packet = |session_id: u32, sequence: u32| {
        let header = osa_protocol::Header {
            device_id: 1,
            session_id,
            stream_id: 0,
            sequence,
            sample_rate: 48_000,
            timestamp: u64::from(sequence) * 48,
            total_channels: 1,
            first_channel: 0,
            channels: 1,
            frames: 48,
            format: SampleFormat::Int32,
            resent: false,
        };
        let mut out = [0; 1452];
        let length = header.encode(&[1; 48], &mut out).unwrap();
        out[..length].to_vec()
    };
    let mut requester = Requester::for_player(0.2, 48_000);
    let asked = |requester: &mut Requester, now| {
        let mut found = Vec::new();
        requester.poll(now, |bytes| {
            let request = ResendRequest::parse(bytes).unwrap();
            found.push((request.session_id, request.ranges().collect::<Vec<_>>()));
        });
        found
    };
    let range = |first, count| SequenceRange { first, count };
    requester.receive(&packet(1, 10), 0.0);
    requester.receive(&packet(1, 13), 0.003);
    assert_eq!(asked(&mut requester, 0.004), [], "it could be reordering");
    assert_eq!(asked(&mut requester, 0.006), [(1, vec![range(11, 2)])]);
    assert_eq!(asked(&mut requester, 0.007), [], "wait for the answer");

    assert!(requester.receive(&packet(2, 0), 0.01));
    assert!(!requester.receive(&packet(1, 14), 0.011), "the old session");
    requester.receive(&packet(2, 2), 0.012);
    requester.receive(&packet(2, 4), 0.014);
    let expected = [(2, vec![range(1, 1), range(3, 1)])];
    assert_eq!(asked(&mut requester, 0.017), expected);
    // One turns up, so only the other is asked for again.
    requester.receive(&packet(2, 1), 0.02);
    assert_eq!(asked(&mut requester, 0.04), [(2, vec![range(3, 1)])]);
    assert_eq!(asked(&mut requester, 0.5), [], "too late to be useful");
}

#[test]
fn only_valid_requests_for_recent_packets_are_answered() {
    let config = StreamConfig {
        device_id: 5,
        session_id: 6,
        stream_id: 7,
        sample_rate: 48_000,
        channels: 1,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    };
    let request_from = |device, session, stream, ranges: &[(u32, u16)]| {
        let ranges: Vec<_> = ranges
            .iter()
            .map(|&(first, count)| SequenceRange { first, count })
            .collect();
        let mut out = [0; 1452];
        let length = ResendRequest::encode(device, session, stream, &ranges, &mut out).unwrap();
        out[..length].to_vec()
    };
    let request = |ranges: &[(u32, u16)]| request_from(5, 6, 7, ranges);
    let answers = |resender: &mut Resender, asked: &mut ResendQueue, limit| {
        let mut found = Vec::new();
        resender.resend(asked, limit, |bytes| {
            let header = MediaPacket::parse(bytes).unwrap().header;
            assert!(header.resent);
            found.push(header.sequence);
        });
        found
    };
    let mut packetizer = Packetizer::new(config);
    let mut resender = Resender::new(&config);
    let mut asked = ResendQueue::default();
    assert!(resender.request(&mut asked, &request(&[(0, 10)])));
    assert_eq!(
        answers(&mut resender, &mut asked, 99),
        [],
        "nothing was sent yet"
    );
    let mut sequence = 0;
    let mut send = |resender: &mut Resender, count| {
        for _ in 0..count {
            packetizer
                .send_block(&[256; 48], |packet| resender.store(sequence, packet))
                .unwrap();
            sequence += 1;
        }
    };
    send(&mut resender, 10_000);

    for (device, session, stream) in [(99, 6, 7), (5, 99, 7), (5, 6, 99)] {
        let wrong = request_from(device, session, stream, &[(9990, 1)]);
        assert!(!resender.request(&mut asked, &wrong));
    }
    assert!(!resender.request(&mut asked, b"junk"));
    assert_eq!(answers(&mut resender, &mut asked, 99), []);
    // 1808 is the oldest one kept, and 9999 the newest. Repeats count once.
    let wanted = request(&[(9998, 9), (1806, 3), (9998, 1), (u32::MAX, 2)]);
    assert!(resender.request(&mut asked, &wanted));
    assert_eq!(answers(&mut resender, &mut asked, 2), [9998, 9999]);
    assert_eq!(answers(&mut resender, &mut asked, 2), [1808]);

    // However much is asked for, resending stops when the credit is spent...
    for _ in 0..3 {
        assert!(resender.request(&mut asked, &request(&[(1808, 4096)])));
        answers(&mut resender, &mut asked, usize::MAX);
    }
    assert!(resender.request(&mut asked, &request(&[(8000, 100)])));
    assert_eq!(answers(&mut resender, &mut asked, 99), []);
    // ...for that receiver only...
    let mut other = ResendQueue::default();
    assert!(resender.request(&mut other, &request(&[(8000, 100)])));
    assert_eq!(answers(&mut resender, &mut other, 99).len(), 99);
    // ...and each new packet earns a quarter of one back.
    send(&mut resender, 40);
    assert!(resender.request(&mut asked, &request(&[(8000, 100)])));
    assert_eq!(answers(&mut resender, &mut asked, 99).len(), 10);
}

#[test]
fn resend_reaches_the_assembler_as_well() {
    let config = StreamConfig {
        device_id: 1,
        session_id: 1,
        stream_id: 0,
        sample_rate: 48_000,
        channels: 8,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    };
    let mut packetizer = Packetizer::new(config);
    let mut packets = Vec::new();
    for _ in 0..100 {
        packetizer
            .send_block(&[256; 384], |p| packets.push(p.to_vec()))
            .unwrap();
    }
    let mut late = packets.remove(50);
    osa_protocol::mark_resent(&mut late);
    packets.insert(70, late);
    let mut receiver = StreamReceiver::new();
    let missing = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = |audio: Audio| {
        let gaps = audio.present.iter().filter(|&&p| !p).count();
        missing.fetch_add(gaps, Relaxed);
    };
    let now = std::time::Instant::now();
    for packet in &packets {
        receiver.handle(packet, now, count);
    }
    receiver.finish(count);
    let report = receiver.report();
    assert_eq!(
        (report.missing, report.resent, report.out_of_order),
        (0, 1, 0)
    );
    assert_eq!(missing.load(Relaxed), 0);
}

#[test]
fn small_streams_are_repaired_quickly_too() {
    let mut sender = StreamSender::new(StreamConfig {
        device_id: 1,
        session_id: 1,
        stream_id: 0,
        sample_rate: 48_000,
        channels: 2,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    });
    let mut asked = ResendQueue::default();
    for _ in 0..40 {
        sender.send_block(&[0; 96], |_| {}).unwrap();
    }
    let range = SequenceRange {
        first: 0,
        count: 40,
    };
    let mut request = [0; 1452];
    let length = ResendRequest::encode(1, 1, 0, &[range], &mut request).unwrap();
    assert!(sender.request(&mut asked, &request[..length]));
    // One millisecond each. This leaves most of the delay for a second try.
    let blocks =
        std::iter::repeat_with(|| sender.resend(&mut asked, |_| {})).take_while(|&n| n > 0);
    assert_eq!(blocks.collect::<Vec<_>>(), [4; 10]);
}
