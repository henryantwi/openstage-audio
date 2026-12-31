//! The driver's behaviour, separate from the COM plumbing in `lib.rs`.
//!
//! Hosts may call back into the driver from the audio callback, so no method
//! holds the lock while it waits for the audio thread or calls the host.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use osa_test_signal::tone;
use osa_transport::prioritise_thread;
use windows_sys::Win32::Media::timeGetTime;

use crate::abi::*;
use crate::network::{Feed, Network};
use crate::settings::{Settings, Source, write_status};

pub const INPUTS: usize = 48;
/// Accepted and discarded for now. Many DAWs expect a stereo output.
pub const OUTPUTS: usize = 2;
pub const SAMPLE_RATE: u32 = 48_000;
/// Buffer sizes are powers of two within this range.
pub const MIN_BUFFER: usize = 64;
pub const MAX_BUFFER: usize = 2048;
pub const PREFERRED_BUFFER: usize = 256;

/// If the host holds the audio thread up for longer than this, carry on from
/// now instead of rushing to catch up.
const MAX_LAG: Duration = Duration::from_millis(200);

/// All tones repeat within this many frames, since they are multiples of 100 Hz.
const TONE_PERIOD: u64 = SAMPLE_RATE as u64 / 100;

/// Sample memory shared with the host, which reads and writes it by pointer.
struct Buffers {
    memory: Box<[UnsafeCell<i32>]>,
    frames: usize,
    /// The input channel each block of `memory` belongs to, or None for outputs.
    channels: Vec<Option<usize>>,
    active: Vec<(bool, i32)>,
    callbacks: Callbacks,
    time_info: bool,
}

// SAFETY: ASIO's double buffering decides who may touch the memory: the driver
// writes one half before announcing it, and the host uses it after that.
unsafe impl Send for Buffers {}
unsafe impl Sync for Buffers {}

impl Buffers {
    fn half(&self, slot: usize, half: usize) -> *mut i32 {
        self.memory[(slot * 2 + half) * self.frames].get()
    }
}

/// Position of the current buffer, readable from any thread without locking.
#[derive(Default)]
struct Position {
    frames: AtomicU64,
    nanoseconds: AtomicU64,
}

struct Running {
    thread: JoinHandle<()>,
    quit: Arc<AtomicBool>,
    /// Receives until it is dropped.
    _network: Option<Network>,
}

#[derive(Default)]
struct State {
    buffers: Option<Arc<Buffers>>,
    running: Option<Running>,
    settings: Settings,
    buffer_frames: usize,
    /// What last went wrong, in words.
    problem: Option<String>,
}

#[derive(Default)]
pub struct Engine {
    state: Mutex<State>,
    position: Arc<Position>,
}

impl Engine {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Input and output latency in frames.
    pub fn latencies(&self) -> (i32, i32) {
        let state = self.state();
        let frames = match state.buffer_frames {
            0 => PREFERRED_BUFFER as u32,
            frames => frames as u32,
        };
        let delay = match state.settings.source {
            Source::Network => state.settings.delay_ms * SAMPLE_RATE / 1000,
            Source::Tones => 0,
        };
        ((frames + delay) as i32, frames as i32 * 2)
    }

    /// What last went wrong, for the host to show.
    pub fn problem(&self) -> String {
        let problem = self.state().problem.clone();
        problem.unwrap_or_else(|| "No error details are available.".into())
    }

    fn fail(state: &mut State, problem: String) -> AsioError {
        write_status(&format!(
            "OpenStage Audio could not start\r\n\r\n{problem}\r\n"
        ));
        state.problem = Some(problem);
        ASE_HW_MALFUNCTION
    }

    /// Frame count and system time of the current buffer.
    pub fn position(&self) -> (u64, u64) {
        (
            self.position.frames.load(Acquire),
            self.position.nanoseconds.load(Acquire),
        )
    }

    pub fn is_active(&self, is_input: bool, channel: i32) -> bool {
        let state = self.state();
        let buffers = state.buffers.as_ref();
        buffers.is_some_and(|b| b.active.contains(&(is_input, channel)))
    }

    /// Allocates a double buffer for each requested channel.
    ///
    /// # Safety
    /// The callbacks must stay valid until the buffers are disposed of.
    pub unsafe fn create_buffers(
        &self,
        requests: &mut [BufferInfo],
        frames: usize,
        callbacks: Callbacks,
    ) -> AsioError {
        let valid = requests.iter().all(|request| {
            let count = if request.is_input != 0 {
                INPUTS
            } else {
                OUTPUTS
            };
            usize::try_from(request.channel).is_ok_and(|channel| channel < count)
        });
        let size_ok = frames.is_power_of_two() && (MIN_BUFFER..=MAX_BUFFER).contains(&frames);
        if !valid || !size_ok || requests.is_empty() || requests.len() > INPUTS + OUTPUTS {
            return ASE_INVALID_PARAMETER;
        }
        if self.state().running.is_some() {
            return ASE_INVALID_MODE;
        }

        // Copied out, because fields of a packed struct cannot be borrowed.
        let Callbacks {
            buffer_switch,
            buffer_switch_time_info,
            asio_message,
            ..
        } = callbacks;
        let time_info = buffer_switch_time_info.is_some()
            && match asio_message {
                // SAFETY: the caller guarantees the callbacks are valid.
                Some(message) => unsafe {
                    message(
                        MSG_SUPPORTS_TIME_INFO,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ) != 0
                },
                None => false,
            };
        if !time_info && buffer_switch.is_none() {
            return ASE_INVALID_PARAMETER;
        }

        let samples = requests.len() * 2 * frames;
        let buffers = Buffers {
            memory: (0..samples).map(|_| UnsafeCell::new(0)).collect(),
            frames,
            channels: requests
                .iter()
                .map(|r| (r.is_input != 0).then_some(r.channel as usize))
                .collect(),
            active: requests
                .iter()
                .map(|r| (r.is_input != 0, r.channel))
                .collect(),
            callbacks,
            time_info,
        };
        for (slot, request) in requests.iter_mut().enumerate() {
            request.buffers = [0, 1].map(|half| buffers.half(slot, half).cast::<c_void>());
        }

        let mut state = self.state();
        // Read again each time, so that reopening the device applies changes.
        match Settings::load() {
            Ok(settings) => state.settings = settings,
            Err(problem) => return Self::fail(&mut state, problem),
        }
        state.buffer_frames = frames;
        state.buffers = Some(Arc::new(buffers));
        ASE_OK
    }

    pub fn dispose_buffers(&self) -> AsioError {
        self.stop();
        match self.state().buffers.take() {
            Some(_) => ASE_OK,
            None => ASE_INVALID_MODE,
        }
    }

    pub fn start(&self) -> AsioError {
        let mut state = self.state();
        if state.running.is_some() {
            return ASE_OK;
        }
        let Some(buffers) = state.buffers.clone() else {
            return ASE_NOT_PRESENT;
        };
        let (network, feed) = match state.settings.source {
            Source::Tones => (None, None),
            Source::Network => match Network::start(&state.settings, buffers.frames) {
                Ok((network, feed)) => (Some(network), Some(feed)),
                Err(problem) => return Self::fail(&mut state, problem),
            },
        };
        self.position.frames.store(0, Release);
        self.position.nanoseconds.store(0, Release);
        let quit = Arc::new(AtomicBool::new(false));
        let thread_quit = Arc::clone(&quit);
        let position = Arc::clone(&self.position);
        let spawned = std::thread::Builder::new()
            .name("OpenStage Audio".into())
            .spawn(move || run(&buffers, &position, &thread_quit, feed));
        match spawned {
            Ok(thread) => {
                state.running = Some(Running {
                    thread,
                    quit,
                    _network: network,
                });
                ASE_OK
            }
            Err(err) => Self::fail(&mut state, format!("a thread could not be started: {err}")),
        }
    }

    /// Stops the audio thread. No callback runs after this returns.
    pub fn stop(&self) -> AsioError {
        // The lock is released here, before waiting for the thread.
        let running = self.state().running.take();
        if let Some(Running {
            thread,
            quit,
            _network,
        }) = running
        {
            quit.store(true, Release);
            // A host that stops from inside its own callback cannot wait for it.
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
        ASE_OK
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The audio thread. It stands in for a sound card's interrupt.
///
/// Without a network feed, it plays test tones.
fn run(buffers: &Buffers, position: &Position, quit: &AtomicBool, mut feed: Option<Feed>) {
    prioritise_thread();

    let mut audio = vec![0; buffers.frames * INPUTS];
    let buffer_seconds = buffers.frames as f64 / f64::from(SAMPLE_RATE);
    let mut due = Instant::now();
    let mut frame = 0_u64;
    let mut half = 0;
    loop {
        // A buffer is ready once its last frame has been "recorded". Following
        // the sender's clock here keeps the network buffer from running dry.
        let speed = feed.as_ref().map_or(1.0, Feed::speed);
        due += Duration::from_secs_f64(buffer_seconds / speed);
        let now = Instant::now();
        if now > due + MAX_LAG {
            due = now;
        } else {
            std::thread::sleep(due.saturating_duration_since(now));
        }
        if quit.load(Acquire) {
            return;
        }

        match &mut feed {
            None => fill_with_tones(&mut audio, frame),
            Some(feed) => feed.render(due, &mut audio),
        }
        copy_to_inputs(buffers, half, &audio);
        // SAFETY: a plain system call. ASIO defines system time by this clock.
        let nanoseconds = u64::from(unsafe { timeGetTime() }) * 1_000_000;
        position.frames.store(frame, Release);
        position.nanoseconds.store(nanoseconds, Release);
        // SAFETY: the host keeps its callbacks valid until the buffers are gone.
        unsafe { notify_host(buffers, half, frame, nanoseconds) };

        frame += buffers.frames as u64;
        half ^= 1;
    }
}

fn fill_with_tones(audio: &mut [i32], first_frame: u64) {
    for (i, frame) in audio.as_chunks_mut::<INPUTS>().0.iter_mut().enumerate() {
        // Tones repeat every period, and small numbers keep them exact.
        let position = (first_frame + i as u64) % TONE_PERIOD;
        for (channel, sample) in frame.iter_mut().enumerate() {
            *sample = tone(channel, position, SAMPLE_RATE);
        }
    }
}

/// Splits interleaved audio into the host's buffers, one per channel.
fn copy_to_inputs(buffers: &Buffers, half: usize, audio: &[i32]) {
    let frames = audio.as_chunks::<INPUTS>().0;
    for (slot, channel) in buffers.channels.iter().enumerate() {
        let Some(channel) = *channel else { continue };
        let memory = buffers.half(slot, half);
        for (i, frame) in frames.iter().enumerate() {
            // SAFETY: `audio` holds as many frames as this half does, and the
            // host is not using this half now.
            unsafe { memory.add(i).write(frame[channel]) };
        }
    }
}

unsafe fn notify_host(buffers: &Buffers, half: usize, frame: u64, nanoseconds: u64) {
    // The second argument tells the host it may process audio right away.
    const DIRECT: i32 = 1;
    let callbacks = buffers.callbacks;
    if buffers.time_info
        && let Some(switch) = callbacks.buffer_switch_time_info
    {
        let mut time = AsioTime {
            reserved: [0; 4],
            info: TimeInfo {
                speed: 1.0,
                system_time: nanoseconds.into(),
                sample_position: frame.into(),
                sample_rate: f64::from(SAMPLE_RATE),
                flags: TIME_VALID | POSITION_VALID | RATE_VALID,
                reserved: [0; 12],
            },
            code: TimeCode {
                speed: 0.0,
                samples: Split64::default(),
                flags: 0,
                future: [0; 64],
            },
        };
        unsafe { switch(&mut time, half as i32, DIRECT) };
    } else if let Some(switch) = callbacks.buffer_switch {
        unsafe { switch(half as i32, DIRECT) };
    }
}
