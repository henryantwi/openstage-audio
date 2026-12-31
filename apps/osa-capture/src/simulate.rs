//! A stand-in for a real console: a different test tone on every channel.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use osa_test_signal::tone;

use osa_recorder::Feeder;

const BLOCK_FRAMES: u64 = 480;

/// Feeds tones at real-time speed until `quit` is set.
pub fn run(mut feeder: Feeder<i32>, channels: usize, sample_rate: u32, quit: &AtomicBool) {
    let start = Instant::now();
    let mut block = Vec::with_capacity(BLOCK_FRAMES as usize * channels);
    let mut frame = 0;
    while !quit.load(Relaxed) {
        block.clear();
        for f in frame..frame + BLOCK_FRAMES {
            block.extend((0..channels).map(|ch| tone(ch, f, sample_rate)));
        }
        feeder.push(&block);
        frame += BLOCK_FRAMES;
        let due = start + Duration::from_secs_f64(frame as f64 / f64::from(sample_rate));
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
    }
}
