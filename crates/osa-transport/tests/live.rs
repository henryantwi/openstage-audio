//! Plays streams through a simulated network and simulated clocks, so minutes of
//! drift take seconds to test.

use std::collections::BinaryHeap;
use std::sync::atomic::Ordering::Relaxed;

use osa_protocol::SampleFormat;
use osa_test_signal::tone;
use osa_transport::*;

const RATE: f64 = 48_000.0;
const BLOCK: usize = 256;
const CHANNELS: usize = 2;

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

struct Simulation {
    seconds: f64,
    /// How much faster the sender's clock runs, in parts per million.
    drift_ppm: f64,
    delay: f64,
    /// Extra seconds a packet takes at a given time, or None if it is lost.
    network: fn(f64, &mut Random) -> Option<f64>,
}

struct Played {
    /// Everything that was played, from the moment the player started.
    samples: Vec<[i32; CHANNELS]>,
    stats: std::sync::Arc<PlayerStats>,
    final_speed: f64,
}

fn simulate(simulation: Simulation) -> Played {
    let wave: Vec<[i32; CHANNELS]> = (0..480)
        .map(|f| std::array::from_fn(|ch| tone(ch, f, 48_000) & !0xFF))
        .collect();
    let mut packetizer = Packetizer::new(StreamConfig {
        device_id: 1,
        session_id: 1,
        stream_id: 0,
        sample_rate: RATE as u32,
        channels: CHANNELS as u16,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    });
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    // Packets on their way, soonest first. Times are in nanoseconds.
    let mut travelling = BinaryHeap::new();
    let mut player = Player::new(CHANNELS, RATE as u32, simulation.delay);
    let mut samples = Vec::new();
    let mut out = [0; BLOCK * CHANNELS];
    let mut sent = 0_u64;
    let mut now = 0.0;
    while now < simulation.seconds {
        let sender_speed = 1.0 + simulation.drift_ppm * 1e-6;
        loop {
            let send_time = (sent + 48) as f64 / RATE / sender_speed;
            if send_time > now {
                break;
            }
            let block: Vec<i32> = (sent..sent + 48)
                .flat_map(|f| wave[(f % 480) as usize])
                .collect();
            packetizer
                .send_block(&block, |packet| {
                    if let Some(extra) = (simulation.network)(send_time, &mut random) {
                        let arrival = ((send_time + 0.0002 + extra) * 1e9) as u64;
                        travelling.push(std::cmp::Reverse((arrival, packet.to_vec())));
                    }
                })
                .unwrap();
            sent += 48;
        }
        while let Some(std::cmp::Reverse((arrival, _))) = travelling.peek() {
            if *arrival as f64 / 1e9 > now {
                break;
            }
            let std::cmp::Reverse((arrival, packet)) = travelling.pop().unwrap();
            player.receive(&packet, arrival as f64 / 1e9);
        }
        player.render(now, &mut out);
        samples.extend(out.as_chunks::<CHANNELS>().0);
        now += BLOCK as f64 / (RATE * player.speed());
    }
    Played {
        samples,
        stats: player.stats(),
        final_speed: player.speed(),
    }
}

/// The tone as it looks after travelling as 24-bit audio.
fn expected(position: u64) -> [i32; CHANNELS] {
    std::array::from_fn(|ch| tone(ch, position % 480, 48_000) & !0xFF)
}

impl Played {
    /// The sound from its first sample on, and where in the tone it starts.
    ///
    /// Packets can overtake each other, so the first one to arrive, which is
    /// where playback starts, need not be the first one sent.
    fn sound(&self) -> (&[[i32; CHANNELS]], u64) {
        let first = self
            .samples
            .iter()
            .position(|s| *s != [0; CHANNELS])
            .unwrap();
        let sound = &self.samples[first..];
        let start = (0..480)
            .find(|start| (0..40).all(|n| sound[n as usize] == expected(start + n)))
            .expect("not the tone that was sent");
        (sound, start)
    }

    /// Checks that everything after the first sound is one unbroken tone.
    fn assert_unbroken(&self) {
        let (sound, start) = self.sound();
        for (n, sample) in sound.iter().enumerate() {
            assert_eq!(*sample, expected(start + n as u64), "broken {n} frames in");
        }
        assert!(sound.len() > self.samples.len() * 9 / 10);
        assert_eq!(self.stats.silent_frames.load(Relaxed), 0);
        assert_eq!(self.stats.jumps.load(Relaxed), 0);
    }

    fn drift_ppm(&self) -> f64 {
        (self.final_speed - 1.0) * 1e6
    }
}

#[test]
fn drifting_clocks_never_break_the_audio() {
    for drift_ppm in [-100.0, 0.0, 100.0] {
        let played = simulate(Simulation {
            seconds: 600.0,
            drift_ppm,
            delay: 0.02,
            network: |_, random| Some(random.next() * 0.005),
        });
        played.assert_unbroken();
        let measured = played.drift_ppm();
        assert!(
            (measured - drift_ppm).abs() < 15.0,
            "{measured} for {drift_ppm}"
        );
    }
}

#[test]
fn delay_spikes_shorter_than_the_buffer_are_inaudible() {
    let played = simulate(Simulation {
        seconds: 120.0,
        drift_ppm: 30.0,
        delay: 0.2,
        // Every 7 seconds the network stalls for 150 ms, then delivers it all.
        network: |time, random| Some((0.15 - time % 7.0).max(0.0) + random.next() * 0.01),
    });
    played.assert_unbroken();
}

#[test]
fn lost_packets_become_silence_and_nothing_else() {
    let played = simulate(Simulation {
        seconds: 60.0,
        drift_ppm: 50.0,
        delay: 0.02,
        network: |_, random| (random.next() > 0.01).then_some(0.0),
    });
    let lost = played.stats.lost.load(Relaxed);
    assert!((400..800).contains(&lost), "lost {lost}");
    assert_eq!(played.stats.silent_frames.load(Relaxed), lost * 48);
    assert_eq!(played.stats.jumps.load(Relaxed), 0);
    // Audio on both sides of a gap still lines up with one continuous tone.
    let (sound, start) = played.sound();
    for (n, sample) in sound.iter().enumerate() {
        assert!(*sample == expected(start + n as u64) || *sample == [0, 0]);
    }
}

#[test]
fn a_lasting_change_in_delay_is_recovered_from() {
    let played = simulate(Simulation {
        seconds: 60.0,
        drift_ppm: 0.0,
        delay: 0.02,
        network: |time, _| Some(if time > 30.0 { 0.1 } else { 0.0 }),
    });
    assert_eq!(played.stats.jumps.load(Relaxed), 1);
    let last_second = &played.samples[played.samples.len() - 48_000..];
    let silent = last_second.iter().filter(|s| **s == [0, 0]).count();
    assert!(silent <= 300, "the tone crosses zero 200 times a second");
}

#[test]
fn a_restarted_sender_is_picked_up_and_old_packets_are_ignored() {
    let packet = |session_id| {
        let mut bytes = Vec::new();
        Packetizer::new(StreamConfig {
            device_id: 1,
            session_id,
            stream_id: 0,
            sample_rate: 48_000,
            channels: 2,
            frames_per_packet: 48,
            format: SampleFormat::Int32,
        })
        .send_block(&[session_id as i32; 96], |packet| bytes = packet.to_vec())
        .unwrap();
        bytes
    };
    let mut player = Player::new(2, 48_000, 0.01);
    let mut out = [0; 96];
    player.receive(&packet(1), 0.0);
    player.receive(&packet(2), 0.1);
    player.receive(&packet(1), 0.1);
    player.render(0.11, &mut out);
    assert_eq!(out, [2; 96]);

    // Nothing for over two seconds: the stream has stopped.
    player.render(3.0, &mut out);
    assert_eq!(out, [0; 96]);
    assert!(!player.stats().playing.load(Relaxed));
}

/// Changes the patch and the delay of a stream whose samples say what they are.
#[test]
fn the_patch_and_the_delay_change_while_it_plays() {
    const SOURCE: usize = 6;
    let value = |channel: usize, frame: u64| ((channel as i32 + 1) << 24) + frame as i32 * 256;
    let mut packetizer = Packetizer::new(StreamConfig {
        device_id: 1,
        session_id: 1,
        stream_id: 0,
        sample_rate: 48_000,
        channels: SOURCE as u16,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    });
    let delay = |ms| std::time::Duration::from_millis(ms);
    let controls = std::sync::Arc::new(Controls::new(3, delay(20)));
    let mut player = Player::with_controls(SOURCE, 48_000, std::sync::Arc::clone(&controls));
    let mut heard = Vec::new();
    for block in 0..400_u64 {
        let now = (block + 1) as f64 / 1000.0;
        let audio: Vec<i32> = (block * 48..block * 48 + 48)
            .flat_map(|frame| (0..SOURCE).map(move |channel| value(channel, frame)))
            .collect();
        packetizer
            .send_block(&audio, |packet| player.receive(packet, now))
            .unwrap();
        match block {
            100 => controls.set_patch(&[5, SILENT, 1]),
            200 => controls.set_delay(delay(60)),
            300 => controls.set_delay(delay(5)),
            350 => controls.set_patch(&[2, 99]),
            _ => {}
        }
        let mut out = [7; 3 * 48];
        player.render(now, &mut out);
        heard.push(out);
    }
    // How long ago was the first frame of this block sent, in milliseconds?
    let age = |block: usize, channel| {
        let frame = (heard[block][0] - value(channel, 0)) / 256;
        (block as f64 * 48.0 + 48.0 - f64::from(frame)) / 48.0
    };
    assert_eq!(heard[90][1] - heard[90][0], 1 << 24);
    assert!((age(90, 0) - 20.0).abs() < 1.5, "{}", age(90, 0));
    assert_eq!(heard[150][1], 0);
    assert_eq!(heard[150][0] - heard[150][2], 4 << 24);
    // While the delay grows, nothing is heard twice.
    assert_eq!(heard[220], [0; 144]);
    assert!((age(260, 5) - 60.0).abs() < 1.5, "{}", age(260, 5));
    assert!((age(320, 5) - 5.0).abs() < 1.5, "{}", age(320, 5));
    assert!((age(360, 2) - 5.0).abs() < 1.5, "{}", age(360, 2));
    assert_eq!(heard[360][1..3], [0, 0]);
    assert_eq!(player.stats().silent_frames.load(Relaxed), 0);
    assert_eq!(player.stats().jumps.load(Relaxed), 0);
}

const SILENT: u16 = osa_protocol::SILENT;

/// The network gets slower for good, but by less than the delay, so nothing is missing.
#[test]
fn jumping_back_plays_nothing_twice() {
    let mut packetizer = Packetizer::new(StreamConfig {
        device_id: 1,
        session_id: 1,
        stream_id: 0,
        sample_rate: 48_000,
        channels: 1,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    });
    let mut player = Player::new(1, 48_000, 0.1);
    let mut travelling = std::collections::VecDeque::new();
    let (mut last, mut heard) = (0, 0);
    for block in 0..8_000_i32 {
        let now = f64::from(block + 1) / 1000.0;
        let audio: Vec<i32> = (1..=48).map(|n| (block * 48 + n) * 256).collect();
        let slower = if block > 3_000 { 0.06 } else { 0.0 };
        packetizer
            .send_block(&audio, |packet| {
                travelling.push_back((now + slower, packet.to_vec()));
            })
            .unwrap();
        while let Some((arrival, packet)) = travelling.pop_front_if(|next| next.0 <= now) {
            player.receive(&packet, arrival);
        }
        let mut out = [0; 48];
        player.render(now, &mut out);
        for sample in out.into_iter().filter(|&sample| sample != 0) {
            assert!(sample > last, "heard twice after {now} s");
            (last, heard) = (sample, heard + 1);
        }
    }
    assert_eq!(player.stats().jumps.load(Relaxed), 1);
    assert!(heard > 48 * 7_500);
}
