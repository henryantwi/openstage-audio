//! Sends audio through a pretend network that loses, repeats and shuffles packets.

use std::time::Instant;

use osa_protocol::SampleFormat;
use osa_test_signal::tone;
use osa_transport::*;

const CHANNELS: usize = 48;
const FRAMES: usize = 48;

fn config(session_id: u32) -> StreamConfig {
    StreamConfig {
        device_id: 1,
        session_id,
        stream_id: 0,
        sample_rate: 48_000,
        channels: CHANNELS as u16,
        frames_per_packet: FRAMES as u16,
        format: SampleFormat::Int24,
    }
}

/// `blocks` milliseconds of test tones as packets.
fn packets(session: u32, blocks: usize) -> Vec<Vec<u8>> {
    let mut packetizer = Packetizer::new(config(session));
    let mut packets = Vec::new();
    for block in 0..blocks {
        let samples: Vec<i32> = (block * FRAMES..(block + 1) * FRAMES)
            .flat_map(|frame| (0..CHANNELS).map(move |ch| tone(ch, frame as u64, 48_000)))
            .collect();
        packetizer
            .send_block(&samples, |packet| packets.push(packet.to_vec()))
            .unwrap();
    }
    packets
}

#[derive(Default)]
struct Output {
    next: Option<u64>,
    frames: u64,
    missing: u64,
}

impl Output {
    /// Checks that audio is continuous and every received sample is right.
    fn check(&mut self, audio: Audio) {
        if let Some(next) = self.next {
            assert_eq!(audio.timestamp, next, "audio must be continuous");
        }
        let samples = audio.samples.as_chunks::<CHANNELS>().0.iter();
        let present = audio.present.as_chunks::<CHANNELS>().0.iter();
        let mut frame = audio.timestamp;
        for (samples, present) in samples.zip(present) {
            for (channel, (&sample, &present)) in samples.iter().zip(present).enumerate() {
                let sent = tone(channel, frame, 48_000) & !0xFF; // 24-bit
                assert_eq!(sample, if present { sent } else { 0 });
                self.missing += u64::from(!present);
            }
            frame += 1;
            self.frames += 1;
        }
        self.next = Some(frame);
    }
}

fn receive<'a>(packets: impl IntoIterator<Item = &'a Vec<u8>>) -> (Output, Report) {
    let mut receiver = StreamReceiver::new();
    let mut output = Output::default();
    let now = Instant::now();
    for packet in packets {
        receiver.handle(packet, now, |audio| output.check(audio));
    }
    receiver.finish(|audio| output.check(audio));
    (output, receiver.report())
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

#[test]
fn a_perfect_network_delivers_everything() {
    let sent = packets(1, 1000);
    assert_eq!(sent.len(), 6000);
    let (output, report) = receive(&sent);
    // The first millisecond is skipped on purpose.
    assert_eq!(output.frames, 999 * 48);
    assert_eq!(output.missing, 0);
    assert_eq!((report.received, report.missing), (6000, 0));
}

#[test]
fn a_bad_network_loses_only_what_was_lost() {
    let mut random = Random(0x0123_4567_89AB_CDEF);
    let mut sent = packets(1, 1000);
    let last = sent.split_off(sent.len() - 6); // arrive safely, to mark the end
    let first: Vec<_> = sent.drain(..6).collect();
    let mut arrived = Vec::new();
    let mut lost = 0;
    for packet in sent {
        if random.below(50) == 0 {
            lost += 1;
            continue;
        }
        if random.below(50) == 0 {
            arrived.push(packet.clone());
        }
        arrived.push(packet);
    }
    // Delay each packet by up to 100 ms, which is 600 packets.
    let mut delayed: Vec<_> = arrived.into_iter().enumerate().collect();
    delayed.sort_by_cached_key(|(sent_at, _)| sent_at + random.below(600));
    let arrived: Vec<_> = delayed.into_iter().map(|(_, packet)| packet).collect();
    let (output, report) = receive(first.iter().chain(&arrived).chain(&last));
    assert!(lost > 50);
    assert_eq!(output.frames, 999 * 48);
    assert_eq!(output.missing, lost * 8 * 48);
    assert_eq!(report.missing, lost);
    assert!(report.out_of_order > 0 && report.duplicates > 0);
    assert_eq!(report.too_late, 0);
}

#[test]
fn joining_and_leaving_mid_stream_is_clean() {
    let sent = packets(1, 100);
    let (output, _) = receive(&sent[8..sent.len() - 3]);
    assert_eq!(output.missing, 0);
    assert_eq!(output.frames, 97 * 48);
}

#[test]
fn short_outages_become_silence_and_long_ones_are_skipped() {
    let sent = packets(1, 11_000);
    let (output, report) = receive(sent[..600].iter().chain(&sent[6600..7200]));
    assert_eq!(output.frames, 1199 * 48);
    assert_eq!(output.missing, 1000 * 48 * 48);
    assert_eq!(report.skipped_frames, 0);

    let mut receiver = StreamReceiver::new();
    let mut frames = 0;
    let mut count = |audio: Audio| frames += audio.samples.len() / CHANNELS;
    for packet in sent[..600].iter().chain(&sent[63_000..63_600]) {
        receiver.handle(packet, Instant::now(), &mut count);
    }
    receiver.finish(&mut count);
    assert_eq!(receiver.report().skipped_frames, 10_400 * 48);
    assert_eq!(frames, 199 * 48);
}

#[test]
fn audio_lost_before_sending_leaves_a_gap_of_the_right_length() {
    let mut sender = StreamSender::new(config(1));
    let mut sent = Vec::new();
    let mut lost = 0;
    for block in 0..1000 {
        // Not a loss on the network, so the packets are numbered without a gap.
        if (300..450).contains(&block) || block == 700 {
            sender.skip(FRAMES as u64);
            lost += 1;
            continue;
        }
        let samples: Vec<i32> = (block * FRAMES..(block + 1) * FRAMES)
            .flat_map(|frame| (0..CHANNELS).map(move |ch| tone(ch, frame as u64, 48_000)))
            .collect();
        sender
            .send_block(&samples, |packet| sent.push(packet.to_vec()))
            .unwrap();
    }
    let (output, report) = receive(&sent);
    assert_eq!(output.frames, 999 * 48);
    assert_eq!(output.missing, lost * 48 * 48);
    assert_eq!(report.missing, 0);
}

#[test]
fn restarts_other_streams_and_junk_are_recognised() {
    let now = Instant::now();
    let mut receiver = StreamReceiver::new();
    assert_eq!(receiver.handle(b"junk", now, |_| {}), Outcome::Invalid);
    receiver.handle(&packets(1, 1)[0], now, |_| {});
    let mut other = packets(1, 1).remove(0);
    other[15] = 99; // a different device ID
    assert_eq!(receiver.handle(&other, now, |_| {}), Outcome::Ignored);
    assert_eq!(
        receiver.handle(&packets(2, 1)[0], now, |_| {}),
        Outcome::Restarted
    );
    let report = receiver.report();
    assert_eq!((report.invalid, report.other_streams), (1, 1));
}
