//! Loads the built DLL and drives it the way a DAW does.
#![cfg(windows)]

use std::ffi::{CStr, CString, c_char, c_void};
use std::net::UdpSocket;
use std::ops::Range;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use osa_asio::abi::*;
use osa_asio::{CLSID, DRIVER_NAME};
use osa_protocol::{MediaPacket, ResendRequest, SampleFormat, SequenceRange};
use osa_test_signal::tone;
use osa_transport::{ResendQueue, StreamConfig, StreamSender, prioritise_thread};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::core::GUID;

const FACTORY_ID: GUID = GUID::from_u128(0x00000001_0000_0000_c000_000000000046);

#[repr(C)]
struct Object {
    vtbl: *const IasioVtbl<Object>,
}

/// A driver object that is released when dropped, even while running.
struct Driver(*mut Object);

/// Calls an `IASIO` method on a driver.
macro_rules! call {
    ($driver:expr, $method:ident $(, $arg:expr)*) => {{
        let object = $driver.0;
        #[allow(unused_unsafe)]
        unsafe { ((*(*object).vtbl).$method)(object $(, $arg)*) }
    }};
}

impl Drop for Driver {
    fn drop(&mut self) {
        assert_eq!(call!(self, release), 0);
    }
}

fn load_driver() -> Driver {
    let folder = std::env::current_exe().unwrap();
    let dll = folder.with_file_name("osa_asio.dll");
    let wide: Vec<u16> = dll.to_str().unwrap().encode_utf16().chain([0]).collect();
    unsafe {
        let module = LoadLibraryW(wide.as_ptr());
        assert!(!module.is_null(), "could not load {}", dll.display());
        let name = CString::new("DllGetClassObject").unwrap();
        let entry = GetProcAddress(module, name.as_ptr().cast()).unwrap();
        type Entry = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> i32;
        let entry: Entry = std::mem::transmute(entry);
        let mut factory = null_mut::<c_void>();
        assert_eq!(entry(&CLSID, &FACTORY_ID, &mut factory), 0);

        // IClassFactory::CreateInstance is the fourth entry in its table.
        type Create = unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> i32;
        let table = *factory.cast::<*const *const c_void>();
        let create: Create = std::mem::transmute(*table.add(3));
        let mut driver = null_mut::<c_void>();
        assert_eq!(create(factory, null_mut(), &CLSID, &mut driver), 0);
        Driver(driver.cast())
    }
}

/// What the callbacks saw. ASIO callbacks carry no context, so it is global.
struct Seen {
    slots: Vec<(usize, [usize; 2])>, // channel and buffer addresses
    outputs: Vec<(usize, [usize; 2])>,
    frames: usize,
    recorded: Vec<Vec<i32>>,
    halves: Vec<i32>,
    positions: Vec<u64>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
static CALLS: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicPtr<Object> = AtomicPtr::new(null_mut());
/// The callback that takes much too long, counting from 1, or 0 for none.
static SLOW_CALL: AtomicUsize = AtomicUsize::new(0);
/// The callback that stops the driver, counting from 1, or 0 for none.
static STOPPING_CALL: AtomicUsize = AtomicUsize::new(0);
/// Whether it has begun to do that, and whether it has finished.
static STOPPING: AtomicBool = AtomicBool::new(false);
static STOPPED: AtomicBool = AtomicBool::new(false);
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Runs one test at a time, with its own driver settings.
fn exclusive(settings: &str) -> MutexGuard<'static, ()> {
    let guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    std::fs::write(settings_file(), settings).unwrap();
    let folder = settings_file().parent().unwrap().to_owned();
    // SAFETY: the driver only reads these while a test holds the lock.
    unsafe {
        std::env::set_var("OSA_FOLDER", folder);
        // Leaves the real network alone.
        std::env::set_var("OSA_TEST_NETWORK", free_port().to_string());
    }
    guard
}

fn settings_file() -> PathBuf {
    let folder = std::env::temp_dir().join(format!("osa-asio-test-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder.join("settings.txt")
}

/// Reads a number from the driver's status file.
fn status(name: &str) -> f64 {
    let text = std::fs::read_to_string(settings_file().with_file_name("status.txt")).unwrap();
    let line = text.lines().find_map(|line| line.strip_prefix(name));
    let value = line.unwrap_or_else(|| panic!("no {name:?} in {text}"));
    let number = value.trim_start_matches(':').split_whitespace().next();
    number.unwrap().parse().unwrap()
}

/// What the pretend DAW plays on an output.
fn mix_tone(output: usize, frame: u64) -> i32 {
    tone(output + 6, frame, 48_000)
}

fn on_buffer(half: i32) {
    let count = CALLS.fetch_add(1, SeqCst) + 1;
    if count == SLOW_CALL.load(SeqCst) {
        std::thread::sleep(Duration::from_millis(400));
    }
    // Hosts query the driver from the callback, so that must never deadlock.
    let driver = std::mem::ManuallyDrop::new(Driver(ACTIVE.load(SeqCst)));
    if count == STOPPING_CALL.load(SeqCst) {
        STOPPING.store(true, SeqCst);
        assert_eq!(call!(driver, stop), ASE_OK);
        STOPPED.store(true, SeqCst);
        return;
    }
    let mut position = Split64::default();
    assert_eq!(
        call!(driver, get_sample_position, &mut position, null_mut()),
        ASE_OK
    );
    let mut info: ChannelInfo = unsafe { std::mem::zeroed() };
    info.is_input = 1;
    assert_eq!(call!(driver, get_channel_info, &mut info), ASE_OK);

    let mut seen = SEEN.lock().unwrap();
    let seen = seen.as_mut().unwrap();
    seen.halves.push(half);
    seen.positions.push(position.into());
    for (slot, (_, buffers)) in seen.slots.iter().enumerate() {
        let buffer = buffers[half as usize] as *const i32;
        let samples = unsafe { std::slice::from_raw_parts(buffer, seen.frames) };
        seen.recorded[slot].extend_from_slice(samples);
    }
    for &(channel, buffers) in &seen.outputs {
        let buffer = buffers[half as usize] as *mut i32;
        let samples = unsafe { std::slice::from_raw_parts_mut(buffer, seen.frames) };
        for (frame, sample) in (u64::from(position)..).zip(samples) {
            *sample = mix_tone(channel, frame);
        }
    }
}

unsafe extern "C" fn buffer_switch(half: i32, _: i32) {
    on_buffer(half);
}

unsafe extern "C" fn buffer_switch_time_info(
    time: *mut AsioTime,
    half: i32,
    _: i32,
) -> *mut AsioTime {
    on_buffer(half);
    let info = unsafe { (*time).info };
    let position = info.sample_position;
    let seen = SEEN.lock().unwrap();
    assert_eq!(
        u64::from(position),
        *seen.as_ref().unwrap().positions.last().unwrap()
    );
    null_mut()
}

unsafe extern "C" fn wants_time_info(selector: i32, _: i32, _: *mut c_void, _: *mut f64) -> i32 {
    (selector == MSG_SUPPORTS_TIME_INFO).into()
}

unsafe extern "C" fn wants_nothing(_: i32, _: i32, _: *mut c_void, _: *mut f64) -> i32 {
    0
}

fn callbacks(time_info: bool) -> Callbacks {
    Callbacks {
        buffer_switch: Some(buffer_switch),
        sample_rate_did_change: None,
        asio_message: Some(if time_info {
            wants_time_info
        } else {
            wants_nothing
        }),
        buffer_switch_time_info: time_info.then_some(buffer_switch_time_info as _),
    }
}

fn open(driver: &Driver, inputs: &[usize], frames: usize, time_info: bool) -> i32 {
    open_with(driver, inputs, &[0, 1], frames, time_info)
}

fn open_with(
    driver: &Driver,
    inputs: &[usize],
    outputs: &[usize],
    frames: usize,
    time_info: bool,
) -> i32 {
    let request = |is_input, channel| BufferInfo {
        is_input,
        channel,
        buffers: [null_mut(); 2],
    };
    let mut infos: Vec<_> = inputs.iter().map(|&ch| request(1, ch as i32)).collect();
    infos.extend(outputs.iter().map(|&ch| request(0, ch as i32)));
    let mut callbacks = callbacks(time_info);
    let (count, size) = (infos.len() as i32, frames as i32);
    let result = call!(
        driver,
        create_buffers,
        infos.as_mut_ptr(),
        count,
        size,
        &mut callbacks
    );
    ACTIVE.store(driver.0, SeqCst);
    CALLS.store(0, SeqCst);
    let mut slots: Vec<_> = inputs.iter().chain(outputs).zip(&infos).collect();
    let outputs = slots.split_off(inputs.len());
    let addresses = |slots: Vec<(&usize, &BufferInfo)>| {
        let slots = slots.into_iter().map(|(&channel, info)| {
            let buffers = info.buffers;
            (channel, buffers.map(|b| b as usize))
        });
        slots.collect()
    };
    *SEEN.lock().unwrap() = Some(Seen {
        slots: addresses(slots),
        outputs: addresses(outputs),
        frames,
        recorded: vec![Vec::new(); inputs.len()],
        halves: Vec::new(),
        positions: Vec::new(),
    });
    result
}

fn check_recording(least_seconds: f64) {
    let seen = SEEN.lock().unwrap().take().unwrap();
    for (n, (&half, &position)) in seen.halves.iter().zip(&seen.positions).enumerate() {
        assert_eq!(half, n as i32 % 2, "halves must alternate, starting with 0");
        assert_eq!(position, (n * seen.frames) as u64);
    }
    for ((channel, _), samples) in seen.slots.iter().zip(&seen.recorded) {
        assert!(samples.len() as f64 >= least_seconds * 48_000.0);
        for (frame, &sample) in samples.iter().enumerate() {
            assert_eq!(
                sample,
                tone(*channel, frame as u64, 48_000),
                "channel {channel}"
            );
        }
    }
}

#[test]
fn describes_itself() {
    let _guard = exclusive("source = tones");
    let driver = load_driver();
    assert_eq!(call!(driver, init, null_mut()), 1);
    let mut name = [0 as c_char; 32];
    call!(driver, get_driver_name, name.as_mut_ptr());
    let name = unsafe { CStr::from_ptr(name.as_ptr()) };
    assert_eq!(name.to_str().unwrap(), DRIVER_NAME);
    let (mut inputs, mut outputs) = (0, 0);
    assert_eq!(
        call!(driver, get_channels, &mut inputs, &mut outputs),
        ASE_OK
    );
    assert_eq!((inputs, outputs), (48, 2));
    assert_eq!(call!(driver, can_sample_rate, 48_000.0), ASE_OK);
    assert_eq!(call!(driver, can_sample_rate, 44_100.0), ASE_NO_CLOCK);

    let mut info: ChannelInfo = unsafe { std::mem::zeroed() };
    info.is_input = 1;
    info.channel = 47;
    assert_eq!(call!(driver, get_channel_info, &mut info), ASE_OK);
    let label = unsafe { CStr::from_ptr(info.name.as_ptr()) };
    assert_eq!(label.to_str().unwrap(), "OSA In 48");
    info.channel = 48;
    assert_eq!(
        call!(driver, get_channel_info, &mut info),
        ASE_INVALID_PARAMETER
    );
}

#[test]
fn all_48_channels_play_their_own_tone() {
    let _guard = exclusive("source = tones");
    let driver = load_driver();
    let channels: Vec<usize> = (0..48).collect();
    assert_eq!(open(&driver, &channels, 256, true), ASE_OK);
    assert_eq!(call!(driver, start), ASE_OK);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(call!(driver, stop), ASE_OK);
    let calls = CALLS.load(SeqCst);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(CALLS.load(SeqCst), calls, "no callbacks after stop");
    check_recording(0.8);
    assert_eq!(call!(driver, dispose_buffers), ASE_OK);
}

#[test]
fn restarts_with_any_channels_and_every_buffer_size() {
    let _guard = exclusive("source = tones");
    let driver = load_driver();
    for size in [64, 128, 256, 512, 1024, 2048] {
        assert_eq!(open(&driver, &[40, 3, 17], size, false), ASE_OK);
        assert_eq!(call!(driver, start), ASE_OK);
        std::thread::sleep(Duration::from_millis(200));
        // Disposing without stopping first must be safe.
        assert_eq!(call!(driver, dispose_buffers), ASE_OK);
        check_recording(0.05);
    }
}

#[test]
fn releasing_a_running_driver_stops_it() {
    let _guard = exclusive("source = tones");
    let driver = load_driver();
    assert_eq!(open(&driver, &[0], 64, false), ASE_OK);
    assert_eq!(call!(driver, start), ASE_OK);
    std::thread::sleep(Duration::from_millis(50));
    drop(driver);
    let calls = CALLS.load(SeqCst);
    assert!(calls > 0);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(CALLS.load(SeqCst), calls);
}

#[test]
fn bad_requests_are_refused() {
    let _guard = exclusive("source = tones");
    let driver = load_driver();
    assert_eq!(call!(driver, start), ASE_NOT_PRESENT);
    assert_eq!(call!(driver, dispose_buffers), ASE_INVALID_MODE);
    assert_eq!(open(&driver, &[48], 256, true), ASE_INVALID_PARAMETER);
    assert_eq!(open(&driver, &[0], 100, true), ASE_INVALID_PARAMETER);
    assert_eq!(open(&driver, &[0], 4096, true), ASE_INVALID_PARAMETER);
}

/// Sends tones on 48 channels until `quit`, with a clock that runs `ppm` fast.
/// Loses 30 ms of packets twice a second during the `lossy` milliseconds, and
/// answers requests.
fn send_tones(port: u16, ppm: f64, lossy: Range<u32>, quit: &AtomicBool) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let send = |packet: &[u8]| drop(socket.send_to(packet, ("127.0.0.1", port)));
    let mut stream = StreamSender::new(StreamConfig {
        device_id: 7,
        session_id: 7,
        stream_id: 0,
        sample_rate: 48_000,
        channels: 48,
        frames_per_packet: 48,
        format: SampleFormat::Int32,
    });
    let mut asked = ResendQueue::default();
    let mut request = [0; 1452];
    let blocks: Vec<Vec<i32>> = (0..10)
        .map(|n| {
            let frames = n * 48..(n + 1) * 48;
            frames
                .flat_map(|f| (0..48).map(move |ch| tone(ch, f, 48_000)))
                .collect()
        })
        .collect();
    prioritise_thread();
    let started = Instant::now();
    for n in 0_u32.. {
        if quit.load(SeqCst) {
            return;
        }
        let due = Duration::from_secs_f64(f64::from(n) / 1000.0 / (1.0 + ppm * 1e-6));
        std::thread::sleep(due.saturating_sub(started.elapsed()));
        stream
            .send_block(&blocks[n as usize % 10], |packet| {
                if !lossy.contains(&n) || n % 500 >= 30 {
                    send(packet);
                }
            })
            .unwrap();
        while let Ok((length, _)) = socket.recv_from(&mut request) {
            assert!(stream.request(&mut asked, &request[..length]));
        }
        stream.resend(&mut asked, send);
    }
}

/// Things a receiver must put up with: a thousand oversized packets a second,
/// and a stream at a sample rate it cannot play.
fn send_junk(port: u16, quit: &AtomicBool) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut other = StreamSender::new(StreamConfig {
        device_id: 8,
        session_id: 8,
        stream_id: 0,
        sample_rate: 44_100,
        channels: 1,
        frames_per_packet: 48,
        format: SampleFormat::Int24,
    });
    while !quit.load(SeqCst) {
        let _ = socket.send_to(&[0; 1472], ("127.0.0.1", port));
        other
            .send_block(&[0; 48], |packet| {
                let _ = socket.send_to(packet, ("127.0.0.1", port));
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn free_port() -> u16 {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.local_addr().unwrap().port()
}

/// Plays a live stream through the driver and checks every sample of it.
fn play_live(seconds: u64, ppm: f64, lossy: bool, channels: &[usize]) {
    let port = free_port();
    let _guard = exclusive(&format!("delay_ms = 200\nport = {port}"));
    let driver = load_driver();
    assert_eq!(open(&driver, channels, 256, true), ASE_OK);
    let (mut input, mut output) = (0, 0);
    call!(driver, get_latencies, &mut input, &mut output);
    assert_eq!((input, output), (256 + 9600, 512));
    assert_eq!(call!(driver, start), ASE_OK);
    let quit = AtomicBool::new(false);
    // The last second is without loss, because stopping cuts off repairs.
    let end = if lossy {
        seconds as u32 * 1000 - 1000
    } else {
        0
    };
    std::thread::scope(|scope| {
        if lossy {
            scope.spawn(|| send_junk(port, &quit));
        }
        // It lets audio in once it has looked for a system code. Joining in the
        // middle of a block would leave a gap of a millisecond at the start.
        std::thread::sleep(Duration::from_millis(50));
        scope.spawn(|| send_tones(port, ppm, 1000..end, &quit));
        std::thread::sleep(Duration::from_secs(seconds));
        assert_eq!(call!(driver, stop), ASE_OK);
        quit.store(true, SeqCst);
    });

    let seen = SEEN.lock().unwrap().take().unwrap();
    let first = seen.recorded[0]
        .iter()
        .position(|&s| s != 0)
        .expect("no sound");
    let start = (0..480)
        .find(|start| {
            (0..40)
                .all(|n| seen.recorded[0][first + n] == tone(channels[0], start + n as u64, 48_000))
        })
        .expect("not the tone that was sent");
    for (&channel, samples) in channels.iter().zip(&seen.recorded) {
        let sound = &samples[first..];
        assert!(sound.len() as f64 > (seconds as f64 - 0.8) * 48_000.0);
        for (n, &sample) in sound.iter().enumerate() {
            let expected = tone(channel, (start + n as u64) % 480, 48_000);
            assert_eq!(sample, expected, "channel {channel}, {n} frames in");
        }
    }
    let ppm_measured = status("Sender's clock compared with this one");
    println!(
        "clock: {ppm_measured:+.1} ppm, {} late",
        status("Packets too late to play")
    );
    assert_eq!(status("Packets still missing"), 0.0);
    let asked = status("Packets asked for again");
    assert_eq!(status("Packets recovered by asking"), asked);
    if lossy {
        // 32-bit samples need 7 packets a millisecond.
        assert!(
            asked >= (seconds as f64 - 2.0) * 2.0 * 30.0 * 7.0,
            "{asked}"
        );
    }
    assert_eq!(status("Silence from missing audio"), 0.0);
    if seconds >= 120 {
        assert!((ppm_measured - ppm).abs() < 30.0);
    }
}

#[test]
fn network_audio_plays_live_on_all_48_channels() {
    play_live(4, 0.0, false, &(0..48).collect::<Vec<_>>());
}

#[test]
fn dropouts_on_the_network_are_repaired_before_they_are_heard() {
    play_live(6, 0.0, true, &(0..48).collect::<Vec<_>>());
}

/// Run with `cargo test --release -- --ignored`.
#[test]
#[ignore = "takes three minutes"]
fn a_faster_sender_is_followed_without_a_break() {
    play_live(180, 300.0, true, &[0, 47]);
}

/// Runs a driver that sends its outputs here, and returns the packets, with the
/// milliseconds at which each arrived. Asks for one of them again. The DAW hangs in
/// its callback number `slow_call`, if that is not 0.
fn record_mix(
    outputs: &[usize],
    frames: usize,
    seconds: u64,
    slow_call: usize,
) -> Vec<(u64, Vec<u8>)> {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(700)))
        .unwrap();
    let address = socket.local_addr().unwrap();
    let _guard = exclusive(&format!("source = tones\nsend_to = {address}"));
    // Only while holding the lock, because every test shares it.
    SLOW_CALL.store(slow_call, SeqCst);
    let driver = load_driver();
    assert_eq!(open_with(&driver, &[0], outputs, frames, true), ASE_OK);
    let started = Instant::now();
    assert_eq!(call!(driver, start), ASE_OK);
    let mut packets = Vec::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(seconds));
            // Not through `driver`, which belongs to the other thread.
            let driver = std::mem::ManuallyDrop::new(Driver(ACTIVE.load(SeqCst)));
            assert_eq!(call!(driver, stop), ASE_OK);
        });
        let mut bytes = [0; 1452];
        while let Ok((length, sender)) = socket.recv_from(&mut bytes) {
            packets.push((
                started.elapsed().as_millis() as u64,
                bytes[..length].to_vec(),
            ));
            if packets.len() == 500 {
                let wanted = MediaPacket::parse(&packets[400].1).unwrap().header;
                let range = SequenceRange {
                    first: wanted.sequence,
                    count: 1,
                };
                let mut request = [0; 1452];
                let length = ResendRequest::encode(
                    wanted.device_id,
                    wanted.session_id,
                    wanted.stream_id,
                    &[range],
                    &mut request,
                );
                socket.send_to(&request[..length.unwrap()], sender).unwrap();
            }
        }
    });
    SLOW_CALL.store(0, SeqCst);
    assert_eq!(status("Mix packets sent"), packets.len() as f64 - 1.0);
    assert_eq!(status("Mix packets sent again"), 1.0);
    assert_eq!(status("Mix packets that could not be sent"), 0.0);
    packets
}

/// Checks that packets are for an unbroken stretch of time, starting at `next`, and
/// hold what the DAW played, `shift` frames later than it did.
fn check_mix(packets: &[(u64, Vec<u8>)], outputs: &[usize], mut next: u64, shift: u64) {
    for (_, bytes) in packets {
        let packet = MediaPacket::parse(bytes).unwrap();
        let header = packet.header;
        assert_eq!((header.total_channels, header.channels), (2, 2));
        assert_eq!((header.sample_rate, header.stream_id), (48_000, 1));
        if !header.resent {
            assert_eq!(header.timestamp, next);
            next += u64::from(header.frames);
        }
        for (n, sample) in packet.samples().enumerate() {
            let (frame, output) = (header.timestamp + n as u64 / 2, n % 2);
            let expected = if outputs.contains(&output) {
                mix_tone(output, frame - shift) & !0xFF
            } else {
                0
            };
            assert_eq!(sample, expected, "output {output}, frame {frame}");
        }
    }
}

#[test]
fn the_mix_is_sent_exactly_as_the_daw_plays_it() {
    for frames in [64, 256, 2048] {
        let packets = record_mix(&[0, 1], frames, 2, 0);
        assert!(packets.len() > 1800, "{}", packets.len());
        check_mix(&packets, &[0, 1], 0, 0);
    }
}

#[test]
fn an_output_that_the_daw_does_not_use_is_silent() {
    for outputs in [&[1][..], &[]] {
        let packets = record_mix(outputs, 256, 1, 0);
        check_mix(&packets, outputs, 0, 0);
    }
}

#[test]
fn a_daw_that_hangs_leaves_a_gap_and_the_mix_stays_on_time() {
    // The 200th buffer of 256 frames comes after about 1.07 seconds.
    let packets = record_mix(&[0, 1], 256, 3, 200);
    let time = |n: usize| {
        let header = MediaPacket::parse(&packets[n].1).unwrap().header;
        header.timestamp
    };
    let gaps: Vec<_> = (600..packets.len() - 1)
        .filter(|&n| time(n + 1) != time(n) + 48)
        .collect();
    let [gap] = gaps[..] else {
        panic!("gaps after packets {gaps:?}")
    };
    // The packets on both sides of the gap can be partly silent.
    check_mix(&packets[..gap], &[0, 1], 0, 0);
    let after = gap + 2;
    let sample = |n: usize| {
        let packet = MediaPacket::parse(&packets[after].1).unwrap();
        packet.samples().nth(n * 2).unwrap()
    };
    let missed = time(gap + 1) - time(gap);
    assert!((350 * 48..=402 * 48).contains(&missed), "{missed} frames");
    let shift = (missed - 48..=missed + 48)
        .find(|shift| {
            (0..48).all(|n| sample(n) == mix_tone(0, time(after) + n as u64 - shift) & !0xFF)
        })
        .expect("the audio after the gap is wrong");
    check_mix(&packets[after..], &[0, 1], time(after), shift);

    // Whatever the wait, audio arrives as long after its time as before.
    let delay = |n: usize| packets[n].0 as i64 - time(n) as i64 / 48;
    let before = (0..gap).filter(|n| *n != 500).map(delay).min().unwrap();
    let after = (after..packets.len()).map(delay).min().unwrap();
    assert!((before - after).abs() <= 6, "{before} ms, then {after} ms");
}

/// DAWs start and stop devices whenever their settings change, and wait for it.
#[test]
fn starting_and_stopping_is_quick() {
    let _guard = exclusive(&format!("port = {}", free_port()));
    let driver = load_driver();
    assert_eq!(open(&driver, &[0], 256, true), ASE_OK);
    let mut slowest = [Duration::ZERO; 2];
    for cycle in 0..25 {
        let started = Instant::now();
        assert_eq!(call!(driver, start), ASE_OK);
        slowest[0] = slowest[0].max(started.elapsed());
        // From right away to well into its work.
        std::thread::sleep(Duration::from_millis(cycle * 4));
        let stopped = Instant::now();
        assert_eq!(call!(driver, stop), ASE_OK);
        slowest[1] = slowest[1].max(stopped.elapsed());
    }
    println!("starting and stopping took up to {slowest:?}");
    assert!(
        slowest.iter().max() < Some(&Duration::from_millis(400)),
        "{slowest:?}"
    );
}

/// Some DAWs stop a device from inside its callback, while another thread goes on.
#[test]
fn stopping_from_the_callback_is_finished_before_anything_else_starts() {
    let _guard = exclusive(&format!("port = {}", free_port()));
    for release in [false, false, false, true] {
        let driver = load_driver();
        assert_eq!(open(&driver, &[0], 256, false), ASE_OK);
        STOPPING.store(false, SeqCst);
        STOPPED.store(false, SeqCst);
        STOPPING_CALL.store(10, SeqCst);
        assert_eq!(call!(driver, start), ASE_OK);
        while !STOPPING.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(2));
        STOPPING_CALL.store(0, SeqCst);
        if release {
            // Nothing of the driver runs after this.
            drop(driver);
        } else {
            assert_eq!(call!(driver, dispose_buffers), ASE_OK);
            assert_eq!(open(&driver, &[0], 256, false), ASE_OK);
            // The port is free again.
            assert_eq!(call!(driver, start), ASE_OK);
            assert_eq!(call!(driver, stop), ASE_OK);
        }
        // It only has to return from there.
        std::thread::sleep(Duration::from_millis(10));
        assert!(STOPPED.load(SeqCst));
    }
}

#[test]
fn problems_are_explained() {
    let message = |driver: &Driver| {
        let mut text = [0 as c_char; 124];
        call!(driver, get_error_message, text.as_mut_ptr());
        let text = unsafe { CStr::from_ptr(text.as_ptr()) };
        text.to_str().unwrap().to_string()
    };
    let taken = UdpSocket::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let _guard = exclusive(&format!("port = {port}"));
    let driver = load_driver();
    assert_eq!(open(&driver, &[0], 256, true), ASE_OK);
    assert_eq!(call!(driver, start), ASE_HW_MALFUNCTION);
    assert!(
        message(&driver).contains("is in use"),
        "{}",
        message(&driver)
    );

    // Once the port is free, starting works, and stopping frees it again.
    drop(taken);
    for _ in 0..3 {
        assert_eq!(call!(driver, start), ASE_OK);
        assert_eq!(call!(driver, stop), ASE_OK);
    }

    std::fs::write(settings_file(), "delay_ms = lots").unwrap();
    assert_eq!(open(&driver, &[0], 256, true), ASE_HW_MALFUNCTION);
    assert_eq!(
        message(&driver),
        "settings.txt line 1 is not valid: delay_ms = lots"
    );
}
