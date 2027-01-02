//! The "OpenStage Audio" ASIO driver.
//!
//! A DAW finds the driver in the registry, loads this DLL and talks to it
//! through the `IASIO` interface. Its 48 inputs carry audio received over the
//! network, or a different test tone each if the settings file asks for that. Its 2
//! outputs can be sent to another computer.

#![cfg(windows)]
// The linker suggests hiding the DLL entry points from import libraries. It is
// harmless, because nothing links to this DLL.
#![allow(linker_messages)]

#[cfg(target_arch = "x86")]
compile_error!("32-bit ASIO uses a calling convention this driver does not support");

pub mod abi;
mod engine;
mod mix;
mod registry;
mod settings;
mod status;

use std::ffi::{c_char, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering::*};

use windows_sys::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOINTERFACE, E_POINTER, HMODULE,
    S_FALSE, S_OK,
};
use windows_sys::core::GUID;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use abi::*;
use engine::*;

pub const DRIVER_NAME: &str = "OpenStage Audio";
/// Identifies the driver. ASIO uses it both as the class and the interface ID.
pub const CLSID: GUID = GUID {
    data1: 0xccaf1535,
    data2: 0x7f18,
    data3: 0x4f66,
    data4: [0x8e, 0x40, 0x64, 0x88, 0xc5, 0xcb, 0x50, 0x30],
};
const CLSID_TEXT: &str = "{CCAF1535-7F18-4F66-8E40-6488C5CB5030}";

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const IID_ICLASSFACTORY: GUID = GUID::from_u128(0x00000001_0000_0000_c000_000000000046);

/// Live driver objects and server locks. The DLL can unload when it is zero.
static IN_USE: AtomicU32 = AtomicU32::new(0);

unsafe fn is(id: *const GUID, expected: &GUID) -> bool {
    let id = unsafe { &*id };
    (id.data1, id.data2, id.data3, id.data4)
        == (
            expected.data1,
            expected.data2,
            expected.data3,
            expected.data4,
        )
}

/// Copies text into a fixed-size C string field, truncating if needed.
unsafe fn write_text(target: *mut c_char, size: usize, text: &str) {
    let length = text.len().min(size - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr().cast(), target, length);
        *target.add(length) = 0;
    }
}

// ---- The driver object ----

#[repr(C)]
struct Driver {
    vtbl: &'static IasioVtbl<Driver>,
    references: AtomicU32,
    engine: Engine,
}

static DRIVER_VTBL: IasioVtbl<Driver> = IasioVtbl {
    query_interface,
    add_ref,
    release,
    init,
    get_driver_name,
    get_driver_version,
    get_error_message,
    start,
    stop,
    get_channels,
    get_latencies,
    get_buffer_size,
    can_sample_rate,
    get_sample_rate,
    set_sample_rate,
    get_clock_sources,
    set_clock_source,
    get_sample_position,
    get_channel_info,
    create_buffers,
    dispose_buffers,
    control_panel,
    future,
    output_ready,
};

unsafe extern "system" fn query_interface(
    this: *mut Driver,
    id: *const GUID,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    unsafe {
        if is(id, &IID_IUNKNOWN) || is(id, &CLSID) {
            add_ref(this);
            *out = this.cast();
            S_OK
        } else {
            *out = null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn add_ref(this: *mut Driver) -> u32 {
    unsafe { &*this }.references.fetch_add(1, Relaxed) + 1
}

unsafe extern "system" fn release(this: *mut Driver) -> u32 {
    let left = unsafe { &*this }.references.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        // Dropping the engine stops the audio thread.
        drop(unsafe { Box::from_raw(this) });
        IN_USE.fetch_sub(1, AcqRel);
    }
    left
}

unsafe extern "system" fn init(_: *mut Driver, _window: *mut c_void) -> i32 {
    1
}

unsafe extern "system" fn get_driver_name(_: *mut Driver, name: *mut c_char) {
    if !name.is_null() {
        unsafe { write_text(name, 32, DRIVER_NAME) };
    }
}

unsafe extern "system" fn get_driver_version(_: *mut Driver) -> i32 {
    1
}

unsafe extern "system" fn get_error_message(this: *mut Driver, text: *mut c_char) {
    if !text.is_null() {
        let problem = unsafe { &*this }.engine.problem();
        unsafe { write_text(text, 124, &problem) };
    }
}

unsafe extern "system" fn start(this: *mut Driver) -> AsioError {
    unsafe { &*this }.engine.start()
}

unsafe extern "system" fn stop(this: *mut Driver) -> AsioError {
    unsafe { &*this }.engine.stop()
}

unsafe extern "system" fn get_channels(
    _: *mut Driver,
    inputs: *mut i32,
    outputs: *mut i32,
) -> AsioError {
    if inputs.is_null() || outputs.is_null() {
        return ASE_INVALID_PARAMETER;
    }
    unsafe {
        *inputs = INPUTS as i32;
        *outputs = OUTPUTS as i32;
    }
    ASE_OK
}

unsafe extern "system" fn get_latencies(
    this: *mut Driver,
    input: *mut i32,
    output: *mut i32,
) -> AsioError {
    if input.is_null() || output.is_null() {
        return ASE_INVALID_PARAMETER;
    }
    unsafe { (*input, *output) = (*this).engine.latencies() };
    ASE_OK
}

unsafe extern "system" fn get_buffer_size(
    _: *mut Driver,
    min: *mut i32,
    max: *mut i32,
    preferred: *mut i32,
    granularity: *mut i32,
) -> AsioError {
    if min.is_null() || max.is_null() || preferred.is_null() || granularity.is_null() {
        return ASE_INVALID_PARAMETER;
    }
    unsafe {
        *min = MIN_BUFFER as i32;
        *max = MAX_BUFFER as i32;
        *preferred = PREFERRED_BUFFER as i32;
        *granularity = -1; // powers of two
    }
    ASE_OK
}

unsafe extern "system" fn can_sample_rate(_: *mut Driver, rate: f64) -> AsioError {
    if rate == f64::from(SAMPLE_RATE) {
        ASE_OK
    } else {
        ASE_NO_CLOCK
    }
}

unsafe extern "system" fn get_sample_rate(_: *mut Driver, rate: *mut f64) -> AsioError {
    if rate.is_null() {
        return ASE_INVALID_PARAMETER;
    }
    unsafe { rate.write_unaligned(f64::from(SAMPLE_RATE)) };
    ASE_OK
}

unsafe extern "system" fn set_sample_rate(this: *mut Driver, rate: f64) -> AsioError {
    unsafe { can_sample_rate(this, rate) }
}

unsafe extern "system" fn get_clock_sources(
    _: *mut Driver,
    clocks: *mut ClockSource,
    count: *mut i32,
) -> AsioError {
    if clocks.is_null() || count.is_null() || unsafe { *count } < 1 {
        return ASE_INVALID_PARAMETER;
    }
    unsafe {
        (*clocks).index = 0;
        (*clocks).associated_channel = -1;
        (*clocks).associated_group = -1;
        (*clocks).is_current = 1;
        write_text((&raw mut (*clocks).name).cast(), 32, "Internal");
        *count = 1;
    }
    ASE_OK
}

unsafe extern "system" fn set_clock_source(_: *mut Driver, index: i32) -> AsioError {
    if index == 0 {
        ASE_OK
    } else {
        ASE_INVALID_PARAMETER
    }
}

unsafe extern "system" fn get_sample_position(
    this: *mut Driver,
    position: *mut Split64,
    time: *mut Split64,
) -> AsioError {
    let (frames, nanoseconds) = unsafe { &*this }.engine.position();
    unsafe {
        if !position.is_null() {
            *position = frames.into();
        }
        if !time.is_null() {
            *time = nanoseconds.into();
        }
    }
    ASE_OK
}

unsafe extern "system" fn get_channel_info(this: *mut Driver, info: *mut ChannelInfo) -> AsioError {
    if info.is_null() {
        return ASE_INVALID_PARAMETER;
    }
    let (this, info) = unsafe { (&*this, &mut *info) };
    let is_input = info.is_input != 0;
    let (count, label) = if is_input {
        (INPUTS, "OSA In")
    } else {
        (OUTPUTS, "OSA Out")
    };
    if !usize::try_from(info.channel).is_ok_and(|channel| channel < count) {
        return ASE_INVALID_PARAMETER;
    }
    info.is_active = this.engine.is_active(is_input, info.channel).into();
    info.group = 0;
    info.sample_type = SAMPLE_INT32_LSB;
    let name = format!("{label} {}", info.channel + 1);
    unsafe { write_text(info.name.as_mut_ptr(), info.name.len(), &name) };
    ASE_OK
}

unsafe extern "system" fn create_buffers(
    this: *mut Driver,
    infos: *mut BufferInfo,
    count: i32,
    frames: i32,
    callbacks: *mut Callbacks,
) -> AsioError {
    let (Ok(count), Ok(frames)) = (usize::try_from(count), usize::try_from(frames)) else {
        return ASE_INVALID_PARAMETER;
    };
    if infos.is_null() || callbacks.is_null() {
        return ASE_INVALID_PARAMETER;
    }
    unsafe {
        let infos = std::slice::from_raw_parts_mut(infos, count);
        (*this).engine.create_buffers(infos, frames, *callbacks)
    }
}

unsafe extern "system" fn dispose_buffers(this: *mut Driver) -> AsioError {
    unsafe { &*this }.engine.dispose_buffers()
}

/// The "control panel" is the settings file, opened in Notepad.
unsafe extern "system" fn control_panel(_: *mut Driver) -> AsioError {
    match settings::open() {
        Ok(()) => ASE_OK,
        Err(_) => ASE_HW_MALFUNCTION,
    }
}

unsafe extern "system" fn future(_: *mut Driver, selector: i32, _: *mut c_void) -> AsioError {
    if selector == FUTURE_CAN_TIME_INFO {
        ASE_SUCCESS
    } else {
        ASE_INVALID_PARAMETER
    }
}

unsafe extern "system" fn output_ready(_: *mut Driver) -> AsioError {
    ASE_NOT_PRESENT
}

// ---- The class factory, which creates driver objects ----

#[repr(C)]
struct Factory {
    vtbl: &'static FactoryVtbl,
}

#[repr(C)]
struct FactoryVtbl {
    query_interface: unsafe extern "system" fn(*mut Factory, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut Factory) -> u32,
    release: unsafe extern "system" fn(*mut Factory) -> u32,
    create_instance:
        unsafe extern "system" fn(*mut Factory, *mut c_void, *const GUID, *mut *mut c_void) -> i32,
    lock_server: unsafe extern "system" fn(*mut Factory, i32) -> i32,
}

/// The factory has no state, so one static object serves everyone.
static FACTORY: Factory = Factory {
    vtbl: &FactoryVtbl {
        query_interface: factory_query_interface,
        add_ref: factory_keep,
        release: factory_keep,
        create_instance,
        lock_server,
    },
};

unsafe extern "system" fn factory_query_interface(
    this: *mut Factory,
    id: *const GUID,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    unsafe {
        if is(id, &IID_IUNKNOWN) || is(id, &IID_ICLASSFACTORY) {
            *out = this.cast();
            S_OK
        } else {
            *out = null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn factory_keep(_: *mut Factory) -> u32 {
    1
}

unsafe extern "system" fn create_instance(
    _: *mut Factory,
    outer: *mut c_void,
    id: *const GUID,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    unsafe { *out = null_mut() };
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    IN_USE.fetch_add(1, AcqRel);
    let driver = Box::into_raw(Box::new(Driver {
        vtbl: &DRIVER_VTBL,
        references: AtomicU32::new(1),
        engine: Engine::default(),
    }));
    unsafe {
        let result = query_interface(driver, id, out);
        release(driver);
        result
    }
}

unsafe extern "system" fn lock_server(_: *mut Factory, lock: i32) -> i32 {
    if lock != 0 {
        IN_USE.fetch_add(1, AcqRel);
    } else {
        IN_USE.fetch_sub(1, AcqRel);
    }
    S_OK
}

// ---- DLL entry points ----

/// # Safety
/// Called by COM with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    id: *const GUID,
    out: *mut *mut c_void,
) -> i32 {
    if out.is_null() || class.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        if !is(class, &CLSID) {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        factory_query_interface((&raw const FACTORY).cast_mut(), id, out)
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn DllCanUnloadNow() -> i32 {
    if IN_USE.load(Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

/// Tells Windows and all DAWs where the driver is. `root` is HKEY_LOCAL_MACHINE, except in
/// tests.
pub fn register(root: &RegKey, dll: &str) -> std::io::Result<()> {
    registry::register(root, CLSID_TEXT, dll)
}

pub fn unregister(root: &RegKey) -> std::io::Result<()> {
    registry::unregister(root, CLSID_TEXT)
}

/// Run by `regsvr32`. Needs administrator rights.
#[unsafe(no_mangle)]
pub extern "system" fn DllRegisterServer() -> i32 {
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let result = dll_path().and_then(|path| register(&machine, &path));
    if result.is_ok() { S_OK } else { E_FAIL }
}

/// Run by `regsvr32 /u`. Needs administrator rights.
#[unsafe(no_mangle)]
pub extern "system" fn DllUnregisterServer() -> i32 {
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    if unregister(&machine).is_ok() {
        S_OK
    } else {
        E_FAIL
    }
}

/// Keeps this DLL in memory until the program ends, whatever the host does.
fn stay_loaded() {
    use windows_sys::Win32::System::LibraryLoader::*;
    let mut module: HMODULE = null_mut();
    // SAFETY: an address inside this DLL identifies it. If this fails, the DLL stays
    // loaded for as long as the host behaves, as before.
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
            (&raw const FACTORY).cast(),
            &mut module,
        );
    }
}

/// Full path of this DLL, wherever it was loaded from.
fn dll_path() -> std::io::Result<String> {
    use windows_sys::Win32::System::LibraryLoader::*;
    let mut module: HMODULE = null_mut();
    let mut path = [0_u16; 1024];
    // SAFETY: an address inside this DLL identifies it, and the buffer length
    // is passed along with the buffer.
    let length = unsafe {
        let found = GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            (&raw const FACTORY).cast(),
            &mut module,
        );
        if found == 0 {
            return Err(std::io::Error::last_os_error());
        }
        GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) as usize
    };
    if length == 0 || length == path.len() {
        return Err(std::io::Error::other("the driver's path could not be read"));
    }
    String::from_utf16(&path[..length]).map_err(std::io::Error::other)
}
