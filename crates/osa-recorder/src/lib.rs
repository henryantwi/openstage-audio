//! Moves audio from a real-time callback to one WAV file per channel.
//!
//! The callback only copies samples into a preallocated ring buffer. A separate
//! thread does the slow work: measuring levels and writing files.

use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::time::{Duration, Instant};

pub use dasp_sample::I24;
pub use hound::{Result, SampleFormat};
use hound::{WavSpec, WavWriter};
use rtrb::{Consumer, Producer, RingBuffer};

/// How much audio the ring buffer holds while the disk is busy.
const RING_SECONDS: usize = 2;
/// How often WAV headers are updated, so a crash loses only a few seconds.
const FLUSH_EVERY: Duration = Duration::from_secs(5);
/// How many glitch positions are remembered. Later ones are only counted.
const GLITCHES_LOGGED: usize = 16;

/// A sample type that can be stored in a WAV file without losing precision.
pub trait Pcm: Copy + Send + 'static {
    const BITS: u16;
    const FORMAT: SampleFormat = SampleFormat::Int;
    /// Absolute level, where 1.0 is full scale.
    fn level(self) -> f32;
    fn write<W: Write + Seek>(self, file: &mut WavWriter<W>) -> hound::Result<()>;
}

impl Pcm for i16 {
    const BITS: u16 = 16;
    fn level(self) -> f32 {
        f32::from(self).abs() / 32_768.0
    }
    fn write<W: Write + Seek>(self, file: &mut WavWriter<W>) -> hound::Result<()> {
        file.write_sample(self)
    }
}

impl Pcm for I24 {
    const BITS: u16 = 24;
    fn level(self) -> f32 {
        self.inner().unsigned_abs() as f32 / 8_388_608.0
    }
    fn write<W: Write + Seek>(self, file: &mut WavWriter<W>) -> hound::Result<()> {
        file.write_sample(self.inner())
    }
}

impl Pcm for i32 {
    const BITS: u16 = 32;
    fn level(self) -> f32 {
        self.unsigned_abs() as f32 / 2_147_483_648.0
    }
    fn write<W: Write + Seek>(self, file: &mut WavWriter<W>) -> hound::Result<()> {
        file.write_sample(self)
    }
}

impl Pcm for f32 {
    const BITS: u16 = 32;
    const FORMAT: SampleFormat = SampleFormat::Float;
    fn level(self) -> f32 {
        self.abs()
    }
    fn write<W: Write + Seek>(self, file: &mut WavWriter<W>) -> hound::Result<()> {
        file.write_sample(self)
    }
}

/// Counters shared by the callback, the writer thread and the display.
pub struct Stats {
    pub captured_frames: AtomicU64,
    /// Frames lost because the writer could not keep up.
    pub dropped_frames: AtomicU64,
    /// Glitches reported by the driver or operating system.
    glitches: AtomicU64,
    /// Captured frame count when each of the first glitches was reported.
    glitch_frames: [AtomicU64; GLITCHES_LOGGED],
    /// Tells the writer to finish once the ring buffer is empty.
    pub stop: AtomicBool,
    // Peaks are non-negative f32 bit patterns, which sort in the same order as
    // the numbers they represent, so `fetch_max` works on them.
    live_peaks: Vec<AtomicU32>,
    overall_peaks: Vec<AtomicU32>,
}

impl Stats {
    pub fn new(channels: usize) -> Self {
        let peaks = || (0..channels).map(|_| AtomicU32::new(0)).collect();
        Self {
            captured_frames: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(0),
            glitches: AtomicU64::new(0),
            glitch_frames: std::array::from_fn(|_| AtomicU64::new(0)),
            stop: AtomicBool::new(false),
            live_peaks: peaks(),
            overall_peaks: peaks(),
        }
    }

    /// Records a glitch. Safe to call from the audio thread.
    pub fn add_glitch(&self) {
        let index = self.glitches.fetch_add(1, Relaxed) as usize;
        if let Some(slot) = self.glitch_frames.get(index) {
            slot.store(self.captured_frames.load(Relaxed), Relaxed);
        }
    }

    pub fn glitches(&self) -> u64 {
        self.glitches.load(Relaxed)
    }

    /// Positions, in frames, of the first glitches.
    pub fn glitch_frames(&self) -> Vec<u64> {
        let count = self.glitches() as usize;
        let slots = self.glitch_frames.iter().take(count);
        slots.map(|slot| slot.load(Relaxed)).collect()
    }

    /// When the first glitches were, for people to read.
    pub fn glitch_times(&self, sample_rate: u32) -> String {
        let seconds = |frame| format!("{:.2} s", frame as f64 / f64::from(sample_rate));
        let times: Vec<_> = self.glitch_frames().into_iter().map(seconds).collect();
        times.join(", ")
    }

    /// Raises the peaks to cover some interleaved samples.
    pub fn note_peaks<T: Pcm>(&self, interleaved: &[T]) {
        let channels = self.live_peaks.len();
        for channel in 0..channels {
            let samples = interleaved.iter().skip(channel).step_by(channels);
            let peak = samples.fold(0.0_f32, |peak, sample| peak.max(sample.level()));
            self.live_peaks[channel].fetch_max(peak.to_bits(), Relaxed);
            self.overall_peaks[channel].fetch_max(peak.to_bits(), Relaxed);
        }
    }

    /// Peak of each channel since the last call.
    pub fn take_live_peaks(&self) -> Vec<f32> {
        let take = |peak: &AtomicU32| f32::from_bits(peak.swap(0, Relaxed));
        self.live_peaks.iter().map(take).collect()
    }

    /// Peak of each channel over the whole recording.
    pub fn overall_peaks(&self) -> Vec<f32> {
        let load = |peak: &AtomicU32| f32::from_bits(peak.load(Relaxed));
        self.overall_peaks.iter().map(load).collect()
    }
}

/// The callback's side of the ring buffer.
pub struct Feeder<T> {
    producer: Producer<T>,
    channels: usize,
    stats: Arc<Stats>,
}

impl<T: Pcm> Feeder<T> {
    /// Queues interleaved samples. Never blocks, allocates or does I/O.
    ///
    /// If the buffer is full, whole frames are dropped and counted, so channels
    /// always stay aligned with each other.
    pub fn push(&mut self, samples: &[T]) {
        let frames = samples.len() / self.channels;
        let accepted = frames.min(self.producer.slots() / self.channels);
        let count = accepted * self.channels;
        if let Ok(chunk) = self.producer.write_chunk_uninit(count) {
            chunk.fill_from_iter(samples[..count].iter().copied());
        }
        self.stats
            .captured_frames
            .fetch_add(accepted as u64, Relaxed);
        self.stats
            .dropped_frames
            .fetch_add((frames - accepted) as u64, Relaxed);
    }
}

/// The writer thread's side: one open WAV file per channel.
pub struct Recorder<T> {
    consumer: Consumer<T>,
    files: Vec<WavWriter<BufWriter<File>>>,
    stats: Arc<Stats>,
}

pub fn channel_path(folder: &Path, channel: usize) -> PathBuf {
    folder.join(format!("ch{:02}.wav", channel + 1))
}

/// Creates the WAV files and the ring buffer that feeds them.
pub fn create<T: Pcm>(
    folder: &Path,
    channels: usize,
    sample_rate: u32,
    stats: Arc<Stats>,
) -> hound::Result<(Feeder<T>, Recorder<T>)> {
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: T::BITS,
        sample_format: T::FORMAT,
    };
    let files = (0..channels)
        .map(|channel| WavWriter::create(channel_path(folder, channel), spec))
        .collect::<Result<_>>()?;
    // A whole number of frames, so a frame never wraps around the end.
    let (producer, consumer) = RingBuffer::new(sample_rate as usize * RING_SECONDS * channels);
    let feeder = Feeder {
        producer,
        channels,
        stats: Arc::clone(&stats),
    };
    let recorder = Recorder {
        consumer,
        files,
        stats,
    };
    Ok((feeder, recorder))
}

impl<T: Pcm> Recorder<T> {
    /// Writes audio until `stats.stop` is set and the ring buffer is empty.
    pub fn run(mut self) -> hound::Result<()> {
        let channels = self.files.len();
        let mut last_flush = Instant::now();
        loop {
            // Read before checking for audio, so nothing queued earlier is missed.
            let stopping = self.stats.stop.load(Acquire);
            let available = self.consumer.slots() / channels * channels;
            if available == 0 {
                if stopping {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            if let Ok(chunk) = self.consumer.read_chunk(available) {
                let (first, second) = chunk.as_slices();
                for samples in [first, second] {
                    write_block(&mut self.files, &self.stats, samples)?;
                }
                chunk.commit_all();
            }
            if last_flush.elapsed() >= FLUSH_EVERY {
                for file in &mut self.files {
                    file.flush()?;
                }
                last_flush = Instant::now();
            }
        }
        self.files.into_iter().try_for_each(WavWriter::finalize)
    }
}

fn write_block<T: Pcm>(
    files: &mut [WavWriter<BufWriter<File>>],
    stats: &Stats,
    interleaved: &[T],
) -> hound::Result<()> {
    let channels = files.len();
    for (channel, file) in files.iter_mut().enumerate() {
        for &sample in interleaved.iter().skip(channel).step_by(channels) {
            sample.write(file)?;
        }
    }
    stats.note_peaks(interleaved);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use osa_test_signal::tone;

    fn temp_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("osa-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn forty_eight_channels_are_recorded_bit_for_bit() {
        const CHANNELS: usize = 48;
        const RATE: u32 = 48_000;
        const FRAMES: usize = 24_000;
        let folder = temp_folder("exact");
        let stats = Arc::new(Stats::new(CHANNELS));
        let (mut feeder, recorder) =
            create::<i32>(&folder, CHANNELS, RATE, Arc::clone(&stats)).unwrap();
        let writer = std::thread::spawn(move || recorder.run());

        // An odd block size, so blocks never line up with the ring buffer.
        for start in (0..FRAMES).step_by(441) {
            let block: Vec<i32> = (start..FRAMES.min(start + 441))
                .flat_map(|frame| (0..CHANNELS).map(move |ch| tone(ch, frame as u64, RATE)))
                .collect();
            feeder.push(&block);
        }
        stats.stop.store(true, Release);
        writer.join().unwrap().unwrap();

        assert_eq!(stats.dropped_frames.load(Relaxed), 0);
        for channel in 0..CHANNELS {
            let mut file = hound::WavReader::open(channel_path(&folder, channel)).unwrap();
            let samples: Vec<i32> = file.samples().map(Result::unwrap).collect();
            assert_eq!(samples.len(), FRAMES);
            for (frame, &sample) in samples.iter().enumerate() {
                assert_eq!(sample, tone(channel, frame as u64, RATE), "ch {channel}");
            }
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_full_buffer_drops_whole_frames_and_counts_them() {
        let folder = temp_folder("full");
        let stats = Arc::new(Stats::new(3));
        // Holds 2 seconds at 10 Hz: 20 frames.
        let (mut feeder, recorder) = create::<i16>(&folder, 3, 10, Arc::clone(&stats)).unwrap();
        let samples: Vec<i16> = (0..25 * 3).map(|n| n % 3 + 1).collect();
        feeder.push(&samples);
        assert_eq!(stats.captured_frames.load(Relaxed), 20);
        assert_eq!(stats.dropped_frames.load(Relaxed), 5);

        stats.stop.store(true, Release);
        recorder.run().unwrap();
        for channel in 0..3 {
            let mut file = hound::WavReader::open(channel_path(&folder, channel)).unwrap();
            let samples: Vec<i16> = file.samples().map(Result::unwrap).collect();
            assert_eq!(samples, vec![channel as i16 + 1; 20]);
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn glitches_are_all_counted_but_only_the_first_are_located() {
        let stats = Stats::new(1);
        for frame in 0..20 {
            stats.captured_frames.store(frame * 100, Relaxed);
            stats.add_glitch();
        }
        assert_eq!(stats.glitches(), 20);
        assert_eq!(stats.glitch_frames().len(), GLITCHES_LOGGED);
        assert_eq!(stats.glitch_frames()[..3], [0, 100, 200]);
    }

    #[test]
    fn full_scale_is_level_one_in_every_format() {
        assert_eq!(i16::MIN.level(), 1.0);
        assert_eq!(i32::MIN.level(), 1.0);
        assert_eq!(I24::new(-8_388_608).unwrap().level(), 1.0);
        assert_eq!(I24::new(4_194_304).unwrap().level(), 0.5);
        assert_eq!((-1.0_f32).level(), 1.0);
    }
}
