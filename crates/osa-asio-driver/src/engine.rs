//! The driver's behaviour, separate from the COM plumbing in `lib.rs`.
//!
//! Hosts may call back into the driver from the audio callback, so no method
//! holds the lock while it waits for the audio thread or calls the host.

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use osa_live::{Feed, ListenConfig, Network, NetworkConfig, QueueWriter, SinkSetup, journal};
use osa_test_signal::tone;
use osa_transport::prioritise_thread;
use windows_sys::Win32::Media::timeGetTime;

use crate::abi::*;
use crate::mix::{self, MixSender};
use osa_live::settings::{Settings, Source};

use crate::settings::write_status;
use crate::status::Reporter;

pub const INPUTS: usize = 48;
/// What the driver is called in reports and logs.
const PROGRAM: &str = "driver";
/// Tells the inputs from the other destinations of this computer.
const SINK_ID: u16 = 0;
/// The DAW's stereo mix.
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
    /// Whether each block of `memory` is an input, and for which channel.
    channels: Vec<(bool, usize)>,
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
    links: Links,
}

/// Everything that runs besides the audio thread. Each part stops when dropped, in
/// this order, so that the last status is complete.
struct Links {
    mix: MixSender,
    network: Network,
    _reporter: Reporter,
}

impl Drop for Links {
    fn drop(&mut self) {
        // Both at once, because a DAW waits for this.
        self.mix.quit();
        self.network.quit();
    }
}

/// The audio thread's ends of the links.
struct Ends {
    /// Without it, the inputs play test tones.
    feed: Option<Feed>,
    mix: QueueWriter,
}

/// The DAW takes a whole buffer at once, so all of it has to be there. This leaves a
/// little time for the way.
fn least_delay_ms(buffer_frames: usize) -> u16 {
    (buffer_frames * 1000).div_ceil(SAMPLE_RATE as usize) as u16 + 3
}

fn link(settings: &Settings, buffer_frames: usize) -> Result<(Links, Ends), String> {
    let least = least_delay_ms(buffer_frames);
    let receives = settings.source == Source::Network;
    let network = Network::start(NetworkConfig {
        program: PROGRAM,
        // Test tones need no port that others know.
        port: if receives { settings.port } else { 0 },
        sink: receives.then_some(SinkSetup {
            sink_id: SINK_ID,
            channels: INPUTS as u16,
            from: settings.from,
            adjustable: true,
            least_delay_ms: least,
        }),
        source: Some(mix::describe()),
    })?;
    if let Some(target) = settings.send_to {
        network.set_fixed_target(target);
    }
    let config = ListenConfig {
        channels: INPUTS,
        sample_rate: SAMPLE_RATE,
        delay: Duration::from_millis(settings.delay_ms.max(least.into()).into()),
        // The DAW takes a whole buffer at once.
        block: Duration::from_secs_f64(buffer_frames as f64 / f64::from(SAMPLE_RATE)),
    };
    let listening = receives.then(|| network.port().listen(config));
    let (feed, received) = listening.unzip();
    network.note("buffer_frames", buffer_frames);
    network.note("test_tones", !receives);
    let (sender, mix) = MixSender::start(&network)?;
    let reporter = Reporter::start(*settings, received, &sender, network.watcher())?;
    let links = Links {
        mix: sender,
        network,
        _reporter: reporter,
    };
    Ok((links, Ends { feed, mix }))
}

#[derive(Default)]
struct State {
    buffers: Option<Arc<Buffers>>,
    running: Option<Running>,
    /// The host stopped from inside its callback, and that is not finished yet.
    closing: bool,
    settings: Settings,
    buffer_frames: usize,
    /// What last went wrong, in words.
    problem: Option<String>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Signalled when `closing` ends.
    closed: Condvar,
}

#[derive(Default)]
pub struct Engine {
    /// The audio thread keeps this while it stops the driver, since the host may
    /// release the driver in the meantime.
    shared: Arc<Shared>,
    position: Arc<Position>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state once nothing is being closed any more, so that the port is free.
    fn settled(&self) -> MutexGuard<'_, State> {
        let closed = self.closed.wait_while(self.state(), |state| state.closing);
        closed.unwrap_or_else(PoisonError::into_inner)
    }
}

impl Engine {
    fn state(&self) -> MutexGuard<'_, State> {
        self.shared.state()
    }

    /// Input and output latency in frames.
    pub fn latencies(&self) -> (i32, i32) {
        let state = self.state();
        let frames = match state.buffer_frames {
            0 => PREFERRED_BUFFER as u32,
            frames => frames as u32,
        };
        // It can have changed since the device was opened.
        let running = state.running.as_ref();
        let delay = running.and_then(|running| running.links.network.port().delay());
        let least = least_delay_ms(frames as usize).into();
        let soon = state.settings.delay_ms.max(least);
        let delay = delay.map_or(soon, |delay| delay.as_millis() as u32);
        let delay = match state.settings.source {
            Source::Network => delay * SAMPLE_RATE / 1000,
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
        journal::open(PROGRAM);
        let message = format!("The audio device could not start: {problem}");
        journal::write(
            journal::Severity::Error,
            "device-failed",
            message,
            ().into(),
        );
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
        usize::try_from(channel)
            .is_ok_and(|channel| buffers.is_some_and(|b| b.channels.contains(&(is_input, channel))))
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
                .map(|r| (r.is_input != 0, r.channel as usize))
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
        // Once it has stopped, another thread may free `self`.
        let shared = Arc::clone(&self.shared);
        self.stop();
        let buffers = shared.state().buffers.take();
        match buffers {
            Some(_) => ASE_OK,
            None => ASE_INVALID_MODE,
        }
    }

    pub fn start(&self) -> AsioError {
        let mut state = self.shared.settled();
        if state.running.is_some() {
            return ASE_OK;
        }
        let Some(buffers) = state.buffers.clone() else {
            return ASE_NOT_PRESENT;
        };
        let (links, ends) = match link(&state.settings, buffers.frames) {
            Ok(linked) => linked,
            Err(problem) => return Self::fail(&mut state, problem),
        };
        self.position.frames.store(0, Release);
        self.position.nanoseconds.store(0, Release);
        let quit = Arc::new(AtomicBool::new(false));
        let thread_quit = Arc::clone(&quit);
        let position = Arc::clone(&self.position);
        let spawned = std::thread::Builder::new()
            .name("OpenStage Audio".into())
            .spawn(move || run(&buffers, &position, &thread_quit, ends));
        match spawned {
            Ok(thread) => {
                state.running = Some(Running {
                    thread,
                    quit,
                    links,
                });
                ASE_OK
            }
            Err(err) => Self::fail(&mut state, format!("a thread could not be started: {err}")),
        }
    }

    /// Stops the audio thread. No callback runs after this returns. That is not promised
    /// if two threads call this at the same time, which hosts must not do.
    pub fn stop(&self) -> AsioError {
        let shared = Arc::clone(&self.shared);
        let mut state = shared.settled();
        let Some(running) = state.running.take() else {
            return ASE_OK;
        };
        let Running {
            thread,
            quit,
            links,
        } = running;
        quit.store(true, Release);
        // A host that stops from inside its own callback cannot wait for it.
        if thread.thread().id() != std::thread::current().id() {
            // The callback may need the lock until then.
            drop(state);
            let _ = thread.join();
            drop(links);
            return ASE_OK;
        }
        // Meanwhile the host's other threads may go on, even to unload this DLL.
        crate::stay_loaded();
        state.closing = true;
        drop(state);
        drop(links);
        // From here on, `self` may be gone.
        shared.state().closing = false;
        shared.closed.notify_all();
        ASE_OK
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The audio thread. It stands in for a sound card's interrupt.
fn run(buffers: &Buffers, position: &Position, quit: &AtomicBool, ends: Ends) {
    prioritise_thread();

    let Ends { mut feed, mut mix } = ends;
    let mut audio = vec![0; buffers.frames * INPUTS];
    let mut played = vec![0; buffers.frames * OUTPUTS];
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
        let mut missed = 0;
        if now > due + MAX_LAG {
            missed = ((now - due).as_secs_f64() * f64::from(SAMPLE_RATE)) as u64;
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
        // The host had until now to fill the other half.
        if frame > 0 {
            take_outputs(buffers, half ^ 1, &mut played);
            mix.push(&played);
        }
        // Keeps what follows at the right time, as the listeners' clocks went on.
        if missed > 0 {
            mix.skip(missed);
        }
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
    for (slot, &(is_input, channel)) in buffers.channels.iter().enumerate() {
        if !is_input {
            continue;
        }
        let memory = buffers.half(slot, half);
        for (i, frame) in frames.iter().enumerate() {
            // SAFETY: `audio` holds as many frames as this half does, and the
            // host is not using this half now.
            unsafe { memory.add(i).write(frame[channel]) };
        }
    }
}

/// Interleaves what the host played, and clears it, so that a host that skips a
/// buffer is silent instead of repeating itself. Outputs it does not use are silent.
fn take_outputs(buffers: &Buffers, half: usize, audio: &mut [i32]) {
    audio.fill(0);
    for (slot, &(is_input, channel)) in buffers.channels.iter().enumerate() {
        if is_input {
            continue;
        }
        let memory = buffers.half(slot, half);
        for (i, frame) in audio.as_chunks_mut::<OUTPUTS>().0.iter_mut().enumerate() {
            // SAFETY: as in `copy_to_inputs`.
            frame[channel] = unsafe { memory.add(i).replace(0) };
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
