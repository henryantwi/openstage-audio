//! Carries audio from a device's real-time callback to the thread that sends it.
//!
//! If the sending thread falls so far behind that the queue fills up, audio is lost.
//! The queue remembers exactly where and how much, so that everything after it still
//! ends up at the right time.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use dasp_sample::{FromSample, Sample};
use osa_recorder::Stats;
use rtrb::{Consumer, Producer, RingBuffer};

/// Gaps that can wait in the queue. If there are more, they are joined together.
const GAPS: usize = 16;

/// Audio that did not fit in the queue.
#[derive(Clone, Copy)]
struct Gap {
    /// Frames that went through the queue before it.
    after: u64,
    frames: u64,
}

/// The callback's end.
pub struct QueueWriter {
    samples: Producer<i32>,
    gaps: Producer<Gap>,
    channels: usize,
    /// Frames put in the queue so far.
    queued: u64,
    /// Frames lost since then, which the reader does not know about yet.
    lost: u64,
    burst: Arc<AtomicUsize>,
    stats: Arc<Stats>,
}

/// The sending thread's end.
pub struct QueueReader {
    samples: Consumer<i32>,
    gaps: Consumer<Gap>,
    channels: usize,
    /// Frames taken from the queue so far.
    taken: u64,
    gap: Option<Gap>,
    block: Vec<i32>,
    /// Samples of `block` that are ready.
    filled: usize,
    burst: Arc<AtomicUsize>,
    stats: Arc<Stats>,
}

/// What comes next in the audio.
#[derive(Debug, PartialEq)]
pub enum Piece<'a> {
    /// One block of interleaved samples.
    Audio(&'a [i32]),
    /// This many frames were lost. Always a whole number of blocks.
    Lost(u64),
}

/// Makes a queue that holds `capacity` frames and is read in blocks of
/// `block_frames`.
pub fn queue(
    channels: usize,
    capacity: usize,
    block_frames: usize,
    stats: &Arc<Stats>,
) -> (QueueWriter, QueueReader) {
    let (samples, samples_out) = RingBuffer::new(capacity * channels);
    let (gaps, gaps_out) = RingBuffer::new(GAPS);
    let burst = Arc::new(AtomicUsize::new(0));
    let writer = QueueWriter {
        samples,
        gaps,
        channels,
        queued: 0,
        lost: 0,
        burst: Arc::clone(&burst),
        stats: Arc::clone(stats),
    };
    let reader = QueueReader {
        samples: samples_out,
        gaps: gaps_out,
        channels,
        taken: 0,
        gap: None,
        block: vec![0; block_frames * channels],
        filled: 0,
        burst,
        stats: Arc::clone(stats),
    };
    (writer, reader)
}

impl QueueWriter {
    /// Queues interleaved samples as 32-bit integers. Never blocks, allocates or
    /// does I/O. What does not fit is lost, in whole frames.
    pub fn push<T: Sample>(&mut self, samples: &[T])
    where
        i32: FromSample<T>,
    {
        let frames = samples.len() / self.channels;
        self.burst.fetch_max(frames, Relaxed);
        let mut room = self.samples.slots() / self.channels;
        if self.lost > 0 {
            // Wait until the queue is half empty, so that there is one long gap
            // rather than many short ones.
            let gap = Gap {
                after: self.queued,
                frames: self.lost,
            };
            if room * 2 * self.channels >= self.samples.buffer().capacity()
                && self.gaps.push(gap).is_ok()
            {
                self.lost = 0;
            } else {
                room = 0;
            }
        }
        let accepted = frames.min(room);
        let count = accepted * self.channels;
        if let Ok(chunk) = self.samples.write_chunk_uninit(count) {
            chunk.fill_from_iter(samples[..count].iter().map(|&s| s.to_sample()));
        }
        let lost = (frames - accepted) as u64;
        self.queued += accepted as u64;
        self.lost += lost;
        self.stats
            .captured_frames
            .fetch_add(accepted as u64, Relaxed);
        self.stats.dropped_frames.fetch_add(lost, Relaxed);
    }

    /// Notes that the device itself missed this many frames.
    pub fn skip(&mut self, frames: u64) {
        self.lost += frames;
        self.stats.dropped_frames.fetch_add(frames, Relaxed);
    }
}

impl QueueReader {
    /// Frames waiting to be read.
    pub fn waiting(&self) -> usize {
        let partial = self.filled % self.block.len();
        (self.samples.slots() + partial) / self.channels
    }

    /// Frames in each block that `read` returns.
    pub fn block_frames(&self) -> usize {
        self.block.len() / self.channels
    }

    /// The most frames the device has delivered at a time so far.
    pub fn burst(&self) -> usize {
        self.burst.load(Relaxed)
    }

    /// The next piece of audio, or None if there is not a whole block yet.
    pub fn read(&mut self) -> Option<Piece<'_>> {
        if self.filled == self.block.len() {
            self.filled = 0;
        }
        while self.filled < self.block.len() {
            // Looked up before the gaps. A gap is queued before the audio that
            // follows it, so that audio cannot be mistaken for earlier audio.
            let waiting = self.samples.slots() / self.channels;
            self.gap = self.gap.or_else(|| self.gaps.pop().ok());

            let wanted = (self.block.len() - self.filled) / self.channels;
            let before_gap = self.gap.map_or(u64::MAX, |gap| gap.after - self.taken);
            if let Some(gap) = &mut self.gap
                && before_gap == 0
            {
                let block_frames = (self.block.len() / self.channels) as u64;
                let whole = gap.frames / block_frames * block_frames;
                let part = gap.frames.min(wanted as u64);
                let lost = if self.filled == 0 && whole > 0 {
                    whole
                } else {
                    part
                };
                gap.frames -= lost;
                if gap.frames == 0 {
                    self.gap = None;
                }
                if self.filled == 0 && whole > 0 {
                    return Some(Piece::Lost(whole));
                }
                // Blocks must be complete, so silence fills the rest of this one.
                let count = part as usize * self.channels;
                self.block[self.filled..self.filled + count].fill(0);
                self.filled += count;
                continue;
            }

            let frames = wanted
                .min(waiting)
                .min(usize::try_from(before_gap).unwrap_or(usize::MAX));
            if frames == 0 {
                return None;
            }
            let count = frames * self.channels;
            let chunk = self.samples.read_chunk(count).ok()?;
            let (first, second) = chunk.as_slices();
            let target = &mut self.block[self.filled..self.filled + count];
            target[..first.len()].copy_from_slice(first);
            target[first.len()..].copy_from_slice(second);
            chunk.commit_all();
            self.filled += count;
            self.taken += frames as u64;
        }
        self.stats.note_peaks(&self.block);
        Some(Piece::Audio(&self.block))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dasp_sample::I24;
    use osa_test_signal::tone;

    const CHANNELS: usize = 3;
    const BLOCK: usize = 48;

    /// Frames that say where they belong.
    fn frames(range: std::ops::Range<u64>) -> Vec<i32> {
        range
            .flat_map(|frame| (0..CHANNELS as u64).map(move |ch| (frame * 10 + ch + 1) as i32))
            .collect()
    }

    /// Reads all there is, checks that it is in the right place, and returns the
    /// silent and skipped frames.
    fn drain(reader: &mut QueueReader, position: &mut u64) -> (u64, u64) {
        let (mut silent, mut skipped) = (0, 0);
        while let Some(piece) = reader.read() {
            match piece {
                Piece::Lost(lost) => {
                    assert_eq!(lost % BLOCK as u64, 0);
                    skipped += lost;
                    *position += lost;
                }
                Piece::Audio(block) => {
                    assert_eq!(block.len(), BLOCK * CHANNELS);
                    for frame in block.as_chunks::<CHANNELS>().0 {
                        if frame.iter().all(|&s| s == 0) {
                            silent += 1;
                        } else {
                            assert_eq!(frame[..], frames(*position..*position + 1));
                        }
                        *position += 1;
                    }
                }
            }
        }
        (silent, skipped)
    }

    #[test]
    fn every_sample_format_becomes_32_bits() {
        let stats = Arc::new(Stats::new(1));
        let (mut writer, mut reader) = queue(1, 64, 4, &stats);
        writer.push(&[1_i16, -1, i16::MAX, i16::MIN]);
        let shifted = [1 << 16, -(1 << 16), 0x7FFF_0000, i32::MIN];
        assert_eq!(reader.read(), Some(Piece::Audio(&shifted)));
        writer.push(&[1, -1, 8_388_607, -8_388_608].map(I24::new_unchecked));
        let shifted = [1 << 8, -(1 << 8), 0x7FFF_FF00, i32::MIN];
        assert_eq!(reader.read(), Some(Piece::Audio(&shifted)));
        writer.push(&[5, -5, i32::MAX, i32::MIN]);
        let same = [5, -5, i32::MAX, i32::MIN];
        assert_eq!(reader.read(), Some(Piece::Audio(&same)));
        // Windows hands out floating-point audio. Too loud must clip, not wrap.
        writer.push(&[0.5_f32, -1.0, 1.5, f32::NAN]);
        let scaled = [1 << 30, i32::MIN, i32::MAX, 0];
        assert_eq!(reader.read(), Some(Piece::Audio(&scaled)));
        // Every 24-bit value survives the trip through floating point.
        for value in [1, -1, 8_388_607, -8_388_607, 1_234_567] {
            writer.push(&[value as f32 / 8_388_608.0; 4]);
            assert_eq!(reader.read(), Some(Piece::Audio(&[value << 8; 4])));
        }
    }

    #[test]
    fn blocks_of_any_size_come_out_the_same() {
        let stats = Arc::new(Stats::new(CHANNELS));
        let (mut writer, mut reader) = queue(CHANNELS, 1000, BLOCK, &stats);
        let (mut written, mut position) = (0, 0);
        for size in [1, 47, 48, 49, 441, 480, 512, 7].repeat(50) {
            writer.push(&frames(written..written + size));
            written += size;
            assert_eq!(drain(&mut reader, &mut position), (0, 0));
            assert!(
                written - position < BLOCK as u64,
                "a whole block is waiting"
            );
        }
        assert_eq!(stats.dropped_frames.load(Relaxed), 0);
        assert_eq!(stats.captured_frames.load(Relaxed), written);
    }

    #[test]
    fn audio_after_an_overflow_is_still_in_the_right_place() {
        // Overflows of many lengths, starting at many places within a block.
        for size in [32, 100, 441] {
            for stall in 1..60 {
                let stats = Arc::new(Stats::new(CHANNELS));
                let (mut writer, mut reader) = queue(CHANNELS, 1000, BLOCK, &stats);
                let (mut written, mut position) = (0, 0);
                let (mut silent, mut skipped) = (0, 0);
                for round in 0..200 {
                    writer.push(&frames(written..written + size));
                    written += size;
                    // The reader stops for a while, twice.
                    if (20..20 + stall).contains(&round) || (100..100 + stall).contains(&round) {
                        continue;
                    }
                    let gaps = drain(&mut reader, &mut position);
                    silent += gaps.0;
                    skipped += gaps.1;
                }
                let lost = stats.dropped_frames.load(Relaxed);
                assert_eq!(silent + skipped, lost, "{size} {stall}");
                assert_eq!(stats.captured_frames.load(Relaxed) + lost, written);
                assert!(written - position < BLOCK as u64);
                assert_eq!(lost > 0, stall * size > 1000 - size, "{size} {stall}");
            }
        }
    }

    #[test]
    fn audio_the_device_missed_leaves_a_gap_of_the_same_length() {
        for missed in [1, 47, 48, 100, 9_600] {
            let stats = Arc::new(Stats::new(CHANNELS));
            let (mut writer, mut reader) = queue(CHANNELS, 1000, BLOCK, &stats);
            writer.push(&frames(0..64));
            writer.skip(missed);
            writer.push(&frames(64 + missed..264 + missed));
            let mut position = 0;
            let (silent, skipped) = drain(&mut reader, &mut position);
            assert_eq!(silent + skipped, missed);
            assert!(264 + missed - position < BLOCK as u64);
        }
    }

    #[test]
    fn a_reader_that_keeps_stalling_never_misplaces_audio() {
        let stats = Arc::new(Stats::new(CHANNELS));
        let (mut writer, mut reader) = queue(CHANNELS, 2000, BLOCK, &stats);
        const TOTAL: u64 = 3_000_000;
        let thread = std::thread::spawn(move || {
            let mut written = 0;
            while written < TOTAL {
                let size = 1 + written * 7919 % 480;
                writer.push(&frames(written..written + size));
                written += size;
                if written % 5 == 0 {
                    std::thread::yield_now();
                }
            }
            // The reader learns of a gap once there is audio after it.
            while writer.lost > 0 {
                std::thread::yield_now();
                writer.push(&frames(written..written + 1));
                written += 1;
            }
            // Completes the last block that has a gap in it.
            writer.push(&frames(written..written + BLOCK as u64));
            written + BLOCK as u64
        });
        let (mut position, mut lost, mut round) = (0, 0, 0_u64);
        while !thread.is_finished() {
            let gaps = drain(&mut reader, &mut position);
            lost += gaps.0 + gaps.1;
            round += 1;
            if round % 50 == 0 {
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
        }
        let written = thread.join().unwrap();
        let gaps = drain(&mut reader, &mut position);
        lost += gaps.0 + gaps.1;
        assert!(written - position < BLOCK as u64);
        assert!(lost > 0, "the test never filled the queue");
        assert_eq!(lost, stats.dropped_frames.load(Relaxed));
    }

    #[test]
    fn a_gap_is_seen_before_the_audio_that_follows_it() {
        let stats = Arc::new(Stats::new(CHANNELS));
        let (mut writer, mut reader) = queue(CHANNELS, BLOCK, BLOCK, &stats);
        let thread = std::thread::spawn(move || {
            let mut written = 0;
            // Overflow, then add one frame the moment the queue is empty.
            for size in [BLOCK as u64 + 5, 1].repeat(20_000) {
                let audio = frames(written..written + size);
                while writer.samples.slots() < BLOCK * CHANNELS {
                    std::hint::spin_loop();
                }
                writer.push(&audio);
                written += size;
            }
        });
        let mut position = 0;
        while !thread.is_finished() {
            drain(&mut reader, &mut position);
        }
        thread.join().unwrap();
        assert!(position > 1_000_000, "{position}");
    }

    #[test]
    fn levels_are_measured() {
        let stats = Arc::new(Stats::new(2));
        let (mut writer, mut reader) = queue(2, 960, 480, &stats);
        let audio: Vec<i32> = (0..480)
            .flat_map(|frame| [tone(0, frame, 48_000), 0])
            .collect();
        writer.push(&audio);
        assert_eq!((reader.waiting(), reader.burst()), (480, 480));
        assert!(reader.read().is_some());
        assert_eq!(reader.waiting(), 0);
        let peaks = stats.take_live_peaks();
        assert!((peaks[0] - 0.25).abs() < 0.001, "{peaks:?}");
        assert_eq!(peaks[1], 0.0);
        assert_eq!(stats.overall_peaks(), peaks);
        assert_eq!(stats.take_live_peaks(), [0.0, 0.0]);
    }
}
