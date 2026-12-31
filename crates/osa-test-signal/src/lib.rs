//! Test tones that make every channel recognisable, so swapped or missing
//! channels are obvious.

use std::f64::consts::TAU;

/// One 32-bit sample of a channel's tone. Channels count from 0: the first is a
/// 100 Hz sine, the second 200 Hz and so on, all peaking at -12 dB.
pub fn tone(channel: usize, frame: u64, sample_rate: u32) -> i32 {
    let hz = (channel as u64 + 1) * 100;
    let rate = u64::from(sample_rate);
    let phase = (hz * frame % rate) as f64 / rate as f64;
    ((phase * TAU).sin() * 0.25 * f64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_channel_repeats_at_its_own_frequency() {
        for channel in 0..48 {
            let upward_crossings = (0..48_000)
                .filter(|&f| tone(channel, f, 48_000) <= 0 && tone(channel, f + 1, 48_000) > 0)
                .count();
            assert_eq!(upward_crossings, (channel + 1) * 100);
        }
    }
}
