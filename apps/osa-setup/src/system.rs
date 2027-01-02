//! What only Windows itself can do.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use osa_desk::Result;
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SESSION, WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::System::WindowsProgramming::GetUserNameW;
use windows::Win32::UI::Shell::{
    FOLDERID_CommonPrograms, FOLDERID_ProgramFiles, IShellLinkW, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC,
    SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, Interface, PCWSTR, PWSTR, w};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::install::{NAME, Places};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Lets this thread use COM until it is dropped.
struct Com(bool);

impl Com {
    fn start() -> Self {
        // SAFETY: each success is paired with the call below, on the same thread, since
        // this cannot be sent to another one.
        let result =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Self(result.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: see above.
            unsafe { CoUninitialize() };
        }
    }
}

/// Makes a shortcut, as in the start menu.
pub fn shortcut(link: &Path, program: &Path, about: &str) -> windows::core::Result<()> {
    let _com = Com::start();
    let (link, path, about) = (wide(link), wide(program), wide(about));
    // SAFETY: all texts end with a zero and live until the end, and the objects count
    // who uses them.
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell.SetPath(PCWSTR(path.as_ptr()))?;
        shell.SetDescription(PCWSTR(about.as_ptr()))?;
        shell
            .cast::<IPersistFile>()?
            .Save(PCWSTR(link.as_ptr()), true)
    }
}

/// Deletes something when Windows starts the next time. This needs the rights of an
/// administrator, and nothing depends on it.
pub fn delete_at_restart(path: &Path) {
    let path = wide(path);
    // SAFETY: the path ends with a zero.
    let _ = unsafe { MoveFileExW(PCWSTR(path.as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT) };
}

/// Asks Windows itself. Variables such as %ProgramFiles% could say anything.
fn known_folder(id: &GUID) -> Result<PathBuf> {
    // SAFETY: Windows gives a text that ends with a zero, which is freed afterwards.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let path = text.to_string();
        CoTaskMemFree(Some(text.as_ptr().cast()));
        Ok(path?.into())
    }
}

fn system_folder() -> Result<PathBuf> {
    let mut buffer = [0; 300];
    // SAFETY: Windows gets the length along with the buffer.
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length > buffer.len() {
        return Err(windows::core::Error::from_thread().into());
    }
    Ok(String::from_utf16(&buffer[..length])?.into())
}

fn netsh(words: &[String]) -> Result<bool> {
    let status = Command::new(system_folder()?.join("netsh.exe"))
        .args(words)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(status.success())
}

/// Where programs are installed.
pub fn programs() -> Result<PathBuf> {
    if let Some(practice) = practice() {
        return Ok(practice.join("Programs"));
    }
    Ok(known_folder(&FOLDERID_ProgramFiles)?.join(NAME))
}

/// A folder to try everything in, without changing this computer.
pub fn practice() -> Option<PathBuf> {
    std::env::var_os("OSA_SETUP_PRACTICE").map(PathBuf::from)
}

pub fn places() -> Result<Places> {
    if let Some(folder) = practice() {
        let user = RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        return Ok(Places {
            programs: folder.join("Programs"),
            menu: folder.join("Menu"),
            registry: user.create_subkey(r"Software\OsaSetupPractice")?.0,
            netsh: |_| Ok(true),
        });
    }
    Ok(Places {
        programs: programs()?,
        menu: known_folder(&FOLDERID_CommonPrograms)?.join(NAME),
        registry: RegKey::predef(HKEY_LOCAL_MACHINE),
        netsh,
    })
}

/// Whether this runs with the rights of an administrator.
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let size = size_of::<TOKEN_ELEVATION>() as u32;
    let mut length = 0;
    // SAFETY: the size belongs to the buffer, and the token is closed afterwards.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let result = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size,
            &mut length,
        );
        let _ = CloseHandle(token);
        result.is_ok() && elevation.TokenIsElevated != 0
    }
}

/// Who runs this program and who is logged in, if those are not the same. Then the files of
/// the wrong person would change.
pub fn other_user() -> Option<(String, String)> {
    let mut name = [0; 257];
    let mut length = name.len() as u32;
    let mut text = PWSTR::null();
    let mut size = 0;
    // SAFETY: the length belongs to the buffer. Windows gives a text that ends with a zero,
    // which is freed afterwards.
    let (this, logged_in) = unsafe {
        GetUserNameW(Some(PWSTR(name.as_mut_ptr())), &mut length).ok()?;
        let session = WTS_CURRENT_SESSION;
        WTSQuerySessionInformationW(None, session, WTSUserName, &mut text, &mut size).ok()?;
        let logged_in = text.to_string();
        WTSFreeMemory(text.as_ptr().cast());
        let length = (length as usize).saturating_sub(1).min(name.len());
        (String::from_utf16_lossy(&name[..length]), logged_in.ok()?)
    };
    let same = logged_in.is_empty() || this.eq_ignore_ascii_case(&logged_in);
    (!same).then_some((this, logged_in))
}

/// Runs this program again with the rights of an administrator, after Windows has asked
/// for permission, and waits for it. Returns None if people said no.
pub fn run_elevated(words: &str) -> Result<Option<u32>> {
    let _com = Com::start();
    let program = wide(std::env::current_exe()?);
    let words = wide(words);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(words.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: all texts end with a zero and live until the end, and the process handle is
    // closed afterwards.
    unsafe {
        if let Err(err) = ShellExecuteExW(&mut info) {
            let refused = err.code() == ERROR_CANCELLED.to_hresult();
            return if refused { Ok(None) } else { Err(err.into()) };
        }
        let process = info.hProcess;
        WaitForSingleObject(process, INFINITE);
        let mut code = 1;
        let result = GetExitCodeProcess(process, &mut code);
        let _ = CloseHandle(process);
        result?;
        Ok(Some(code))
    }
}
