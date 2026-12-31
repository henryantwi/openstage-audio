use osa_protocol::MediaPacket;

/// A run of reassembled audio, in order and without gaps in time.
pub struct Audio<'a> {
    /// Timestamp of the first frame.
    pub timestamp: u64,
    /// Interleaved samples. Missing ones are silent.
    pub samples: &'a [i32],
    /// Whether each sample was received.
    pub present: &'a [bool],
}

/// Puts packets back in order by timestamp, inside a fixed-size window.
pub struct Assembler {
    channels: usize,
    window: usize,
    max_gap: u64,
    // Ring buffers of `window` frames. Frame t is stored at t % window.
    samples: Vec<i32>,
    present: Vec<bool>,
    /// Timestamp of the oldest frame still in the window.
    base: u64,
    /// Timestamp after the newest frame received.
    end: u64,
    skipped: u64,
}

impl Assembler {
    /// Starts at timestamp `base`, and waits up to `window` frames for late
    /// packets. Gaps longer than `max_gap` frames are skipped, not filled.
    pub fn new(channels: usize, window: usize, max_gap: u64, base: u64) -> Self {
        Self {
            channels,
            window,
            max_gap,
            samples: vec![0; window * channels],
            present: vec![false; window * channels],
            base,
            end: base,
            skipped: 0,
        }
    }

    /// Frames left out because the gap was too long to fill with silence.
    pub fn skipped_frames(&self) -> u64 {
        self.skipped
    }

    /// Adds a packet, and passes on any audio that has waited long enough.
    /// Returns false if the packet arrived too late to be used.
    pub fn insert(&mut self, packet: &MediaPacket, mut out: impl FnMut(Audio)) -> bool {
        let start = packet.header.timestamp;
        let end = start + u64::from(packet.header.frames);
        if start < self.base {
            return false;
        }
        let oldest = end.saturating_sub(self.window as u64);
        if oldest > self.base {
            if start.saturating_sub(self.end) > self.max_gap {
                self.advance(self.end, &mut out);
                self.skipped += start - self.base;
                self.base = start;
            } else {
                self.advance(oldest, &mut out);
            }
        }

        let first = usize::from(packet.header.first_channel);
        let count = usize::from(packet.header.channels);
        let mut samples = packet.samples();
        for frame in start..end {
            let at = self.index(frame) + first;
            for (slot, sample) in self.samples[at..at + count].iter_mut().zip(&mut samples) {
                *slot = sample;
            }
            self.present[at..at + count].fill(true);
        }
        self.end = self.end.max(end);
        true
    }

    /// Passes on everything left. Incomplete frames at the very end are dropped,
    /// because the rest of them may simply not have been sent yet.
    pub fn finish(&mut self, mut out: impl FnMut(Audio)) {
        let mut end = self.end;
        while end > self.base && !self.is_complete(end - 1) {
            end -= 1;
        }
        self.advance(end, &mut out);
    }

    fn index(&self, frame: u64) -> usize {
        (frame % self.window as u64) as usize * self.channels
    }

    fn is_complete(&self, frame: u64) -> bool {
        let at = self.index(frame);
        self.present[at..at + self.channels].iter().all(|&p| p)
    }

    /// Passes on all audio before `target`, including silence for gaps.
    fn advance(&mut self, target: u64, out: &mut impl FnMut(Audio)) {
        while self.base < target {
            let at = self.index(self.base);
            let until_wrap = self.window - at / self.channels;
            let frames = (target - self.base).min(until_wrap as u64);
            let range = at..at + frames as usize * self.channels;
            out(Audio {
                timestamp: self.base,
                samples: &self.samples[range.clone()],
                present: &self.present[range.clone()],
            });
            self.samples[range.clone()].fill(0);
            self.present[range].fill(false);
            self.base += frames;
        }
    }
}
