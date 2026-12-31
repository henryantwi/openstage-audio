//! ASIO's binary interface, matching `asio.h` and `iasiodrv.h` from SDK 2.3.5.

use std::ffi::{c_char, c_void};

use windows_sys::core::GUID;

pub type AsioError = i32;
pub const ASE_OK: AsioError = 0;
/// Only used as the success value of `future`.
pub const ASE_SUCCESS: AsioError = 0x3f48_47a0;
/// Anything the driver itself could not do. `get_error_message` says what.
pub const ASE_HW_MALFUNCTION: AsioError = -999;
pub const ASE_NOT_PRESENT: AsioError = -1000;
pub const ASE_INVALID_PARAMETER: AsioError = -998;
pub const ASE_INVALID_MODE: AsioError = -997;
pub const ASE_NO_CLOCK: AsioError = -995;

/// 32-bit little-endian integer samples.
pub const SAMPLE_INT32_LSB: i32 = 18;

/// `asioMessage` selector: does the host want `bufferSwitchTimeInfo`?
pub const MSG_SUPPORTS_TIME_INFO: i32 = 7;
/// `future` selector: can the driver provide time info?
pub const FUTURE_CAN_TIME_INFO: i32 = 10;

pub const TIME_VALID: u32 = 1;
pub const POSITION_VALID: u32 = 1 << 1;
pub const RATE_VALID: u32 = 1 << 2;

/// A 64-bit number stored as two halves, high half first.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Split64 {
    pub hi: u32,
    pub lo: u32,
}

impl From<u64> for Split64 {
    fn from(value: u64) -> Self {
        Self {
            hi: (value >> 32) as u32,
            lo: value as u32,
        }
    }
}

impl From<Split64> for u64 {
    fn from(value: Split64) -> Self {
        u64::from(value.hi) << 32 | u64::from(value.lo)
    }
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct TimeInfo {
    pub speed: f64,
    pub system_time: Split64,
    pub sample_position: Split64,
    pub sample_rate: f64,
    pub flags: u32,
    pub reserved: [u8; 12],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct TimeCode {
    pub speed: f64,
    pub samples: Split64,
    pub flags: u32,
    pub future: [u8; 64],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct AsioTime {
    pub reserved: [i32; 4],
    pub info: TimeInfo,
    pub code: TimeCode,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct Callbacks {
    pub buffer_switch: Option<unsafe extern "C" fn(index: i32, direct: i32)>,
    pub sample_rate_did_change: Option<unsafe extern "C" fn(rate: f64)>,
    pub asio_message: Option<
        unsafe extern "C" fn(selector: i32, value: i32, message: *mut c_void, opt: *mut f64) -> i32,
    >,
    pub buffer_switch_time_info:
        Option<unsafe extern "C" fn(time: *mut AsioTime, index: i32, direct: i32) -> *mut AsioTime>,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
pub struct BufferInfo {
    pub is_input: i32,
    pub channel: i32,
    pub buffers: [*mut c_void; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ChannelInfo {
    pub channel: i32,
    pub is_input: i32,
    pub is_active: i32,
    pub group: i32,
    pub sample_type: i32,
    pub name: [c_char; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClockSource {
    pub index: i32,
    pub associated_channel: i32,
    pub associated_group: i32,
    pub is_current: i32,
    pub name: [c_char; 32],
}

// The sizes asserted in asio.h for 64-bit builds.
const _: () = {
    assert!(size_of::<TimeInfo>() == 48);
    assert!(size_of::<TimeCode>() == 84);
    assert!(size_of::<AsioTime>() == 148);
    assert!(size_of::<Callbacks>() == 32);
    assert!(size_of::<BufferInfo>() == 24);
    assert!(size_of::<ChannelInfo>() == 52);
    assert!(size_of::<ClockSource>() == 48);
};

/// The `IASIO` function table. The order is part of the interface.
#[repr(C)]
pub struct IasioVtbl<T> {
    pub query_interface: unsafe extern "system" fn(*mut T, *const GUID, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(*mut T) -> u32,
    pub release: unsafe extern "system" fn(*mut T) -> u32,
    pub init: unsafe extern "system" fn(*mut T, *mut c_void) -> i32,
    pub get_driver_name: unsafe extern "system" fn(*mut T, *mut c_char),
    pub get_driver_version: unsafe extern "system" fn(*mut T) -> i32,
    pub get_error_message: unsafe extern "system" fn(*mut T, *mut c_char),
    pub start: unsafe extern "system" fn(*mut T) -> AsioError,
    pub stop: unsafe extern "system" fn(*mut T) -> AsioError,
    pub get_channels: unsafe extern "system" fn(*mut T, *mut i32, *mut i32) -> AsioError,
    pub get_latencies: unsafe extern "system" fn(*mut T, *mut i32, *mut i32) -> AsioError,
    pub get_buffer_size:
        unsafe extern "system" fn(*mut T, *mut i32, *mut i32, *mut i32, *mut i32) -> AsioError,
    pub can_sample_rate: unsafe extern "system" fn(*mut T, f64) -> AsioError,
    pub get_sample_rate: unsafe extern "system" fn(*mut T, *mut f64) -> AsioError,
    pub set_sample_rate: unsafe extern "system" fn(*mut T, f64) -> AsioError,
    pub get_clock_sources:
        unsafe extern "system" fn(*mut T, *mut ClockSource, *mut i32) -> AsioError,
    pub set_clock_source: unsafe extern "system" fn(*mut T, i32) -> AsioError,
    pub get_sample_position:
        unsafe extern "system" fn(*mut T, *mut Split64, *mut Split64) -> AsioError,
    pub get_channel_info: unsafe extern "system" fn(*mut T, *mut ChannelInfo) -> AsioError,
    pub create_buffers:
        unsafe extern "system" fn(*mut T, *mut BufferInfo, i32, i32, *mut Callbacks) -> AsioError,
    pub dispose_buffers: unsafe extern "system" fn(*mut T) -> AsioError,
    pub control_panel: unsafe extern "system" fn(*mut T) -> AsioError,
    pub future: unsafe extern "system" fn(*mut T, i32, *mut c_void) -> AsioError,
    pub output_ready: unsafe extern "system" fn(*mut T) -> AsioError,
}
