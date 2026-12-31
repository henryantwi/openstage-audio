//! Where the audio to send comes from.

use std::time::Duration;

use osa_input::{Piece, QueueReader};
use osa_test_signal::tone;

use crate::{FRAMES, SAMPLE_RATE};

pub enum Source {
    Tones(Tones),
    Device(Paced),
}

impl Source {
    /// Call this once per block of time, then `read` until it returns None.
    pub fn tick(&mut self) {
        match self {
            Self::Tones(tones) => tones.ready = true,
            Self::Device(device) => device.tick(),
        }
    }

    /// Sending may run this late before the ticks that were missed are left out.
    pub fn max_lag(&self) -> Duration {
        match self {
            // After a longer pause, skip ahead instead of sending a burst.
            Self::Tones(_) => Duration::from_millis(100),
            // The queue keeps what was missed, and one tick sends all of it. More
            // ticks would send the rest too early.
            Self::Device(_) => Duration::from_millis(2),
        }
    }

    /// The next piece to send now.
    pub fn read(&mut self) -> Option<Piece<'_>> {
        match self {
            Self::Tones(tones) => tones.read(),
            Self::Device(device) => device.read(),
        }
    }
}

/// Audio captured by a device, spread out evenly.
///
/// Devices deliver many blocks at once. Sending them at once too would make most of
/// them reach the receiver later than the last one, and leave it less time to ask
/// for lost ones again. The price is a delay of one device buffer.
pub struct Paced {
    reader: QueueReader,
    /// Blocks that may still go out before the next tick.
    allowed: usize,
}

impl Paced {
    pub fn new(reader: QueueReader) -> Self {
        Self { reader, allowed: 0 }
    }

    /// One block per tick, but more if there is more waiting than the device
    /// delivers at a time: this computer was busy, or the device's clock is a
    /// little faster than ours. If it is slower, some ticks have nothing to send.
    fn tick(&mut self) {
        let frames = usize::from(FRAMES);
        let normal = self.reader.burst().div_ceil(frames) + 1;
        let waiting = self.reader.waiting() / frames;
        self.allowed = waiting.saturating_sub(normal).max(1);
    }

    fn read(&mut self) -> Option<Piece<'_>> {
        if self.allowed == 0 {
            return None;
        }
        let piece = self.reader.read()?;
        if matches!(piece, Piece::Audio(_)) {
            self.allowed -= 1;
        }
        Some(piece)
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use osa_input::{Stats, queue};
    use std::sync::Arc;

    /// Runs a device for a minute, with its clock `ppm` off, and returns how many
    /// milliseconds after its capture each block goes out: at least and at most.
    fn delays(burst: usize, ppm: f64, stall: std::ops::Range<u64>) -> (f64, f64) {
        let (mut writer, reader) = queue(1, 24_000, FRAMES.into(), &Arc::new(Stats::new(1)));
        let mut source = Source::Device(Paced::new(reader));
        let device_ms = 48.0 * (1.0 + ppm * 1e-6);
        // Until the device's next buffer, a short stall looks like normal waiting.
        let settled = stall.end + burst as u64 / 48 + 5;
        let (mut captured, mut sent) = (0, 0);
        let (mut least, mut most) = (f64::INFINITY, 0.0_f64);
        for tick in 0..60_000_u64 {
            while (captured + burst) as f64 <= tick as f64 * device_ms {
                writer.push(&vec![1_i32; burst]);
                captured += burst;
            }
            if stall.contains(&tick) {
                continue;
            }
            source.tick();
            while let Some(piece) = source.read() {
                assert!(matches!(piece, Piece::Audio(_)));
                sent += 48;
                // The start does not count, until the device's buffer is known.
                if tick > 1000 && !(stall.start..settled).contains(&tick) {
                    let delay = tick as f64 - sent as f64 / device_ms;
                    least = least.min(delay);
                    most = most.max(delay);
                }
            }
        }
        assert!(captured - sent < burst + 3 * 48, "{captured} {sent}");
        (least, most)
    }

    #[test]
    fn device_buffers_are_spread_out_evenly() {
        for burst in [64, 256, 441, 480, 512, 2048] {
            for ppm in [-300.0, -20.0, 0.0, 20.0, 300.0] {
                let (least, most) = delays(burst, ppm, 0..0);
                let buffer = burst as f64 / 48.0;
                println!("{burst} {ppm}: {least:.2} to {most:.2} ms");
                // Without spreading, these would be a whole buffer apart.
                assert!(most - least < 4.0, "{burst} {ppm}: {least} to {most}");
                assert!(most < buffer + 4.0, "{burst} {ppm}: {least} to {most}");
            }
        }
    }

    #[test]
    fn a_stall_is_caught_up_with_within_one_device_buffer() {
        for burst in [480, 2048] {
            for stall in [10, 80, 200] {
                let (least, most) = delays(burst, 0.0, 30_000..30_000 + stall);
                assert!(most - least < 4.0, "{burst} {stall}: {least} to {most}");
            }
        }
    }
}
