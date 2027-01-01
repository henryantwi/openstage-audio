use std::time::Duration;

use osa_live::{Piece, Source};
use osa_test_signal::tone;

use crate::{FRAMES, SAMPLE_RATE};

/// A different test tone on each channel, which the receiver can check exactly.
pub struct Tones {
    channels: usize,
    frame: u64,
    ready: bool,
    block: Vec<i32>,
}

impl Tones {
    pub fn new(channels: usize) -> Self {
        Self {
            channels,
            frame: 0,
            ready: false,
            block: Vec::with_capacity(usize::from(FRAMES) * channels),
        }
    }
}

impl Source for Tones {
    fn tick(&mut self) {
        self.ready = true;
    }

    fn max_lag(&self) -> Duration {
        // After a longer pause, skip ahead instead of sending a burst.
        Duration::from_millis(100)
    }

    fn read(&mut self) -> Option<Piece<'_>> {
        if !std::mem::take(&mut self.ready) {
            return None;
        }
        let frames = self.frame..self.frame + u64::from(FRAMES);
        self.frame = frames.end;
        self.block.clear();
        for frame in frames {
            let samples = (0..self.channels).map(|ch| tone(ch, frame, SAMPLE_RATE));
            self.block.extend(samples);
        }
        Some(Piece::Audio(&self.block))
    }
}
