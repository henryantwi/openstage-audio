//! What can be changed while audio plays, without ever making the audio thread wait.

use std::sync::atomic::{AtomicU16, AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use osa_protocol::SILENT;

/// Turns the knobs of a `Player` from another thread.
pub struct Controls {
    delay_us: AtomicU32,
    /// For each channel that is played, the channel of the stream that it gets.
    patch: Box<[AtomicU16]>,
}

impl Controls {
    /// Each of the `channels` plays the channel of the stream with the same number.
    pub fn new(channels: usize, delay: Duration) -> Self {
        let controls = Self {
            delay_us: AtomicU32::new(0),
            patch: (0..channels).map(|_| AtomicU16::new(SILENT)).collect(),
        };
        controls.set_delay(delay);
        controls.set_patch(&[]);
        controls
    }

    pub fn channels(&self) -> usize {
        self.patch.len()
    }

    /// Changes how long audio is held before it is played.
    pub fn set_delay(&self, delay: Duration) {
        let delay = delay.as_micros().try_into().unwrap_or(u32::MAX);
        self.delay_us.store(delay, Relaxed);
    }

    pub fn delay(&self) -> Duration {
        Duration::from_micros(self.delay_us.load(Relaxed).into())
    }

    /// Changes which channel of the stream each channel plays. An empty patch lets each
    /// one play the channel with the same number.
    pub fn set_patch(&self, patch: &[u16]) {
        for (channel, slot) in self.patch.iter().enumerate() {
            let source = match patch {
                [] => channel as u16,
                patch => patch.get(channel).copied().unwrap_or(SILENT),
            };
            slot.store(source, Relaxed);
        }
    }

    /// Returns None for a channel that is silent.
    pub(crate) fn source_of(&self, channel: usize) -> Option<usize> {
        let source = self.patch[channel].load(Relaxed);
        (source != SILENT).then_some(source.into())
    }
}

/// The peak level of each channel, measured by an audio thread and read by another.
pub struct Levels(Box<[AtomicU32]>);

impl Levels {
    pub fn new(channels: usize) -> Self {
        Self((0..channels).map(|_| AtomicU32::new(0)).collect())
    }

    /// Takes interleaved audio with `channels` channels. Never waits.
    pub fn note(&self, audio: &[i32], channels: usize) {
        for (channel, peak) in self.0.iter().take(channels).enumerate() {
            let samples = audio.iter().skip(channel).step_by(channels);
            let highest = samples.map(|sample| sample.unsigned_abs()).max();
            peak.fetch_max(highest.unwrap_or(0), Relaxed);
        }
    }

    /// The peaks of the first `channels` channels since the last call, where 2^31 is
    /// full scale.
    pub fn take(&self, channels: usize) -> Vec<u32> {
        let peaks = self.0.iter().take(channels);
        peaks.map(|peak| peak.swap(0, Relaxed)).collect()
    }
}
