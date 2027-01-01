//! Fills a sound card's buffers with what was received.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use osa_live::Feed;

use crate::SAMPLE_RATE;
use crate::resample::{CHANNELS, MAX_FRAMES, Resampler};

/// Sound cards ask for audio at slightly irregular times. This part of each surprise
/// is believed, so that it does not look like a change of the clock.
const TRUST: f64 = 0.02;
/// A surprise longer than this is a real break.
const BREAK_SECONDS: f64 = 0.05;

/// Received audio, at the speed of its sender.
pub trait Audio {
    /// How fast to read, compared with this computer's clock.
    fn speed(&self) -> f64;
    /// Fills `out` with interleaved audio that is due at `due`.
    fn read(&mut self, due: Instant, out: &mut [i32]);
}

impl Audio for Feed {
    fn speed(&self) -> f64 {
        Feed::speed(self)
    }

    fn read(&mut self, due: Instant, out: &mut [i32]) {
        self.render(due, out);
    }
}

/// Live numbers for the window.
#[derive(Default)]
pub struct Meter {
    /// Peak levels since the last look, as the bits of an f32. For numbers that are
    /// not negative, those sort like the numbers themselves.
    peaks: [AtomicU32; CHANNELS],
    /// Buffers filled, which shows that the sound card is alive.
    pub buffers: AtomicU64,
}

impl Meter {
    pub fn take_peaks(&self) -> [f32; CHANNELS] {
        std::array::from_fn(|channel| f32::from_bits(self.peaks[channel].swap(0, Relaxed)))
    }
}

pub struct Output<A> {
    audio: A,
    resampler: Resampler,
    due: Option<Instant>,
    meter: Arc<Meter>,
}

impl<A: Audio> Output<A> {
    pub fn new(audio: A, meter: Arc<Meter>) -> Self {
        Self {
            audio,
            resampler: Resampler::new(),
            due: None,
            meter,
        }
    }

    /// Fills a buffer that the sound card asks for at `now`. Never waits.
    pub fn fill(&mut self, now: Instant, out: &mut [f32]) {
        let mut due = self.steady(now);
        for chunk in out.chunks_mut(MAX_FRAMES * CHANNELS) {
            let speed = self.audio.speed();
            let audio = &mut self.audio;
            self.resampler
                .process(speed, chunk, |input| audio.read(due, input));
            due += duration(chunk.len() / CHANNELS);
        }
        self.due = Some(due);

        for (channel, peak) in self.meter.peaks.iter().enumerate() {
            let samples = out.iter().skip(channel).step_by(CHANNELS);
            let highest = samples.fold(0.0_f32, |highest, sample| highest.max(sample.abs()));
            peak.fetch_max(highest.to_bits(), Relaxed);
        }
        self.meter.buffers.fetch_add(1, Relaxed);
    }

    /// When this buffer was due, judging by the ones before it.
    fn steady(&self, now: Instant) -> Instant {
        let Some(expected) = self.due else { return now };
        let late = now.saturating_duration_since(expected).as_secs_f64();
        let early = expected.saturating_duration_since(now).as_secs_f64();
        if late > BREAK_SECONDS || early > BREAK_SECONDS {
            now
        } else if late > 0.0 {
            expected + Duration::from_secs_f64(late * TRUST)
        } else {
            expected - Duration::from_secs_f64(early * TRUST)
        }
    }
}

fn duration(frames: usize) -> Duration {
    Duration::from_secs_f64(frames as f64 / f64::from(SAMPLE_RATE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use osa_protocol::SampleFormat;
    use osa_transport::{Player, StreamConfig, StreamSender};
    use std::f64::consts::TAU;

    /// A player that lives in simulated time.
    struct Simulated {
        player: Player,
        epoch: Instant,
        network: Vec<(f64, Vec<u8>)>,
    }

    impl Audio for Simulated {
        fn speed(&self) -> f64 {
            self.player.speed()
        }

        fn read(&mut self, due: Instant, out: &mut [i32]) {
            for (arrival, packet) in self.network.drain(..) {
                self.player.receive(&packet, arrival);
            }
            let due = due.saturating_duration_since(self.epoch).as_secs_f64();
            self.player.render(due, out);
        }
    }

    /// Plays a sine for `seconds`, with both clocks off by so many parts per million,
    /// and returns the largest break in it after it started.
    fn largest_break(seconds: u32, sender_ppm: f64, card_ppm: f64) -> f64 {
        const STEP: f64 = 997.0 / 48_000.0 * TAU;
        let mut stream = StreamSender::new(StreamConfig {
            device_id: 1,
            session_id: 1,
            stream_id: 1,
            sample_rate: 48_000,
            channels: 2,
            frames_per_packet: 48,
            format: SampleFormat::Int24,
        });
        let player = Player::new(2, 48_000, 0.2);
        let stats = player.stats();
        let epoch = Instant::now();
        let simulated = Simulated {
            player,
            epoch,
            network: Vec::new(),
        };
        let mut output = Output::new(simulated, Arc::default());
        let (mut block, mut buffer) = (0_u32, [0.0; 480 * 2]);
        let (mut last, mut worst) = ([0.0_f64; 2], 0.0_f64);
        for n in 0..seconds * 100 {
            // Sound cards ask a few milliseconds early or late.
            let jitter = f64::from(n * 7919 % 100) * 0.000_06;
            let now = f64::from(n) * 0.01 / (1.0 + card_ppm * 1e-6) + jitter;
            loop {
                let sent = f64::from(block) * 0.001 / (1.0 + sender_ppm * 1e-6);
                let arrival = sent + f64::from(block * 6151 % 100) * 0.000_05;
                if arrival > now {
                    break;
                }
                let audio: Vec<i32> = (block * 48..(block + 1) * 48)
                    .flat_map(|frame| {
                        let sample = (f64::from(frame) * STEP).sin() * 0.5;
                        [(sample * f64::from(i32::MAX)) as i32; 2]
                    })
                    .collect();
                let network = &mut output.audio.network;
                stream
                    .send_block(&audio, |packet| network.push((arrival, packet.to_vec())))
                    .unwrap();
                block += 1;
            }
            output.fill(epoch + Duration::from_secs_f64(now), &mut buffer);
            for frame in buffer.as_chunks::<2>().0 {
                assert_eq!(frame[0], frame[1]);
                let sample = f64::from(frame[0]);
                // Every sample of a sine follows from the two before it.
                let expected = 2.0 * STEP.cos() * last[0] - last[1];
                if n > 50 {
                    worst = worst.max((sample - expected).abs());
                }
                last = [sample, last[0]];
            }
        }
        assert_eq!(stats.jumps.load(Relaxed), 0);
        assert_eq!(stats.silent_frames.load(Relaxed), 0);
        assert_eq!(stats.late.load(Relaxed), 0);
        assert!(last[0].abs() + last[1].abs() > 0.01, "it went silent");
        worst
    }

    #[test]
    fn a_mix_plays_without_a_break_whatever_the_clocks_do() {
        for (sender, card) in [(0.0, 0.0), (100.0, -100.0), (-300.0, 100.0)] {
            let worst = largest_break(180, sender, card);
            println!("{sender} and {card} ppm: {worst:.6}");
            // One skipped or repeated sample would be up to 0.065.
            assert!(worst < 0.000_2, "{sender} and {card} ppm: {worst}");
        }
    }
}
