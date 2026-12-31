/// Asks the system to run the current thread ahead of ordinary programs.
///
/// Without this, a busy browser or virus scan can delay a thread that sends or
/// receives audio by hundreds of milliseconds. It is safe to carry on if the
/// system refuses. Does nothing except on Windows.
pub fn prioritise_thread() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
        let mut task = 0;
        // SAFETY: a plain system call with a valid name and a valid pointer.
        unsafe { AvSetMmThreadCharacteristicsW(windows_sys::core::w!("Pro Audio"), &mut task) };
    }
}

/// Keeps the computer from going to sleep by itself for as long as the current
/// thread runs. The screen may still turn off. On battery, Windows may ignore this
/// after a while. Does nothing except on Windows.
pub fn stay_awake() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{
            ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        };
        // SAFETY: a plain system call with valid flags.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
    }
}
