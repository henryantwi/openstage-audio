//! Changes the speed of stereo audio very slightly, so that it can follow a clock
//! other than the one it is played by.

use std::f64::consts::PI;

pub const CHANNELS: usize = 2;
/// Input frames that go into each output frame. Half of them are its delay: 0.5 ms.
const TAPS: usize = 48;
/// Positions between two input frames that have a filter of their own. Those in
/// between are interpolated, with an error about 100 dB below the audio.
const PHASES: usize = 512;
/// Shapes the filter: flat up to 20 kHz at a sample rate of 48 kHz.
const KAISER_BETA: f64 = 9.0;
/// The most frames that can be made at once.
pub const MAX_FRAMES: usize = 480;

type Filter = [f32; TAPS];

pub struct Resampler {
    filters: Vec<Filter>,
    /// The input still needed, followed by room for new input.
    input: Vec<i32>,
    /// Where the next output frame is, in input frames. At least 0 and below 1.
    position: f64,
}

/// The modified Bessel function of order zero, which the Kaiser window needs.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..60 {
        term *= (x / 2.0 / f64::from(k)).powi(2);
        sum += term;
    }
    sum
}

/// A windowed sinc filter that reads `fraction` of a frame after the middle.
fn filter(fraction: f64) -> Filter {
    let middle = TAPS as f64 / 2.0 - 1.0;
    let weights: Vec<f64> = (0..TAPS)
        .map(|tap| {
            let x = tap as f64 - middle - fraction;
            let sinc = if x.abs() < 1e-9 {
                1.0
            } else {
                (PI * x).sin() / (PI * x)
            };
            let edge = (1.0 - (x / (TAPS as f64 / 2.0)).powi(2)).max(0.0);
            sinc * bessel(KAISER_BETA * edge.sqrt())
        })
        .collect();
    let sum: f64 = weights.iter().sum();
    std::array::from_fn(|tap| (weights[tap] / sum) as f32)
}

impl Resampler {
    pub fn new() -> Self {
        Self {
            filters: (0..=PHASES)
                .map(|phase| filter(phase as f64 / PHASES as f64))
                .collect(),
            input: vec![0; (TAPS + MAX_FRAMES * 2) * CHANNELS],
            position: 0.0,
        }
    }

    /// Fills `out`, at most `MAX_FRAMES` long, with interleaved audio. `speed` is how
    /// many input frames go into one output frame, from 0.5 to 1.5. `read` has to fill
    /// what it is given with new input. Never allocates.
    pub fn process(&mut self, speed: f64, out: &mut [f32], read: impl FnOnce(&mut [i32])) {
        let speed = speed.clamp(0.5, 1.5);
        let frames = out.len() / CHANNELS;
        assert!(frames <= MAX_FRAMES);
        let end = self.position + speed * frames as f64;
        let used = end as usize * CHANNELS;
        read(&mut self.input[TAPS * CHANNELS..][..used]);

        for (n, frame) in out.as_chunks_mut::<CHANNELS>().0.iter_mut().enumerate() {
            let position = self.position + speed * n as f64;
            let first = position as usize;
            let phase = position.fract() * PHASES as f64;
            let (before, blend) = (phase as usize, phase.fract() as f32);
            let input = &self.input[first * CHANNELS..][..TAPS * CHANNELS];
            let filters = self.filters[before].iter().zip(&self.filters[before + 1]);
            let mut sums = [0.0; CHANNELS];
            for (samples, (a, b)) in input.as_chunks::<CHANNELS>().0.iter().zip(filters) {
                let weight = a + (b - a) * blend;
                for (sum, &sample) in sums.iter_mut().zip(samples) {
                    *sum += weight * sample as f32;
                }
            }
            *frame = sums.map(|sum| sum / 2_147_483_648.0);
        }
        self.input.copy_within(used..used + TAPS * CHANNELS, 0);
        self.position = end.fract();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resamples a sine of `hz` in blocks of many sizes, and returns how far the
    /// result is from the ideal one, in dB below the audio.
    fn error(hz: f64, speed: f64) -> f64 {
        let wave = |frame: f64| (frame * hz / 48_000.0 * 2.0 * PI).sin() * 0.5;
        let mut resampler = Resampler::new();
        let (mut read, mut made) = (0_u32, 0_u32);
        let (mut noise, mut signal) = (0.0, 0.0);
        for size in [480, 1, 441, 7, 256].repeat(80) {
            let mut out = vec![0.0; size * CHANNELS];
            resampler.process(speed, &mut out, |input| {
                for frame in input.as_chunks_mut::<CHANNELS>().0 {
                    let sample = (wave(read.into()) * f64::from(i32::MAX)) as i32;
                    *frame = [sample, -sample];
                    read += 1;
                }
            });
            for frame in out.as_chunks::<CHANNELS>().0 {
                assert_eq!(frame[0], -frame[1]);
                // The first input frame lies TAPS frames into the buffer.
                let delay = (TAPS - (TAPS / 2 - 1)) as f64;
                let ideal = wave(f64::from(made) * speed - delay);
                if made > 100 {
                    noise += (f64::from(frame[0]) - ideal).powi(2);
                    signal += ideal.powi(2);
                }
                made += 1;
            }
        }
        10.0 * (noise / signal).log10()
    }

    #[test]
    fn changing_the_speed_adds_no_audible_error() {
        for hz in [50.0, 997.0, 10_000.0, 18_000.0] {
            for speed in [1.0 - 0.001, 1.0 - 0.000_02, 1.000_004, 1.001] {
                let error = error(hz, speed);
                println!("{hz} Hz at speed {speed}: {error:.0} dB");
                assert!(error < -90.0, "{hz} Hz at speed {speed}: {error} dB");
            }
        }
    }

    #[test]
    fn at_normal_speed_audio_is_not_changed() {
        let error = error(997.0, 1.0);
        assert!(error < -130.0, "{error} dB");
    }
}
