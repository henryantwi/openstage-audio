//! A plain window that shows some text.

use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::w;

use crate::Shared;

const WIDTH: i32 = 560;
const HEIGHT: i32 = 300;
const REFRESH_MS: u32 = 100;
/// The number that build.rs gives the icon.
const ICON: *const u16 = std::ptr::without_provenance(1);
/// The colours of the other windows, with blue first.
const BACKGROUND: u32 = 0x001B_1715;
const TEXT: u32 = 0x00ED_EAE8;

/// The program has one window, and Windows calls its procedure without context.
static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Sizes are for a screen at 100%, or 96 dots per inch.
fn scaled(size: i32) -> i32 {
    // SAFETY: a plain system call.
    size * unsafe { GetDpiForSystem() } as i32 / 96
}

/// Shows a message, or prints it if the output goes somewhere.
pub fn tell(title: &str, text: &str) {
    // SAFETY: plain system calls with valid strings.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            let (title, text) = (wide(title), wide(text));
            MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK);
        } else {
            println!("{text}");
        }
    }
}

/// Shows the window until it is closed or `quit` is set.
pub fn run(title: &str, shared: &Arc<Shared>) {
    let _ = SHARED.set(Arc::clone(shared));
    let title = wide(title);
    // SAFETY: system calls with valid pointers, from the thread that owns the window.
    unsafe {
        SetProcessDPIAware();
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: w!("OsaListen"),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(instance, ICON),
            ..std::mem::zeroed()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            0,
            class.lpszClassName,
            title.as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            scaled(WIDTH),
            scaled(HEIGHT),
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return;
        }
        let dark: i32 = 1;
        // Old versions of Windows do not know this, and then the frame stays light.
        DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const dark).cast(),
            size_of::<i32>() as u32,
        );
        SetTimer(window, 1, REFRESH_MS, None);
        ShowWindow(window, SW_SHOWNORMAL);
        let mut message = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_TIMER => {
                let quit = SHARED.get().is_none_or(|shared| shared.quit.load(Relaxed));
                if quit {
                    DestroyWindow(window);
                } else {
                    InvalidateRect(window, null(), 0);
                }
                0
            }
            WM_PAINT => {
                paint(window);
                0
            }
            // `paint` covers everything, and erasing first would flicker.
            WM_ERASEBKGND => 1,
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

/// Draws the text in memory first, so that it does not flicker.
unsafe fn paint(window: HWND) {
    let text = SHARED.get().map(|shared| shared.text()).unwrap_or_default();
    // Ends with a zero, so the pointer is valid even when there is no text yet.
    let text = wide(&text);
    unsafe {
        let mut paint = std::mem::zeroed();
        let screen = BeginPaint(window, &mut paint);
        let mut area: RECT = std::mem::zeroed();
        GetClientRect(window, &mut area);
        let (width, height) = (area.right, area.bottom);

        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let old_bitmap = SelectObject(memory, bitmap);
        let font = CreateFontW(
            -scaled(15),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.into(),
            OUT_DEFAULT_PRECIS.into(),
            CLIP_DEFAULT_PRECIS.into(),
            CLEARTYPE_QUALITY.into(),
            FIXED_PITCH.into(),
            w!("Consolas"),
        );
        let old_font = SelectObject(memory, font);

        let brush = CreateSolidBrush(BACKGROUND);
        FillRect(memory, &area, brush);
        DeleteObject(brush);
        SetBkMode(memory, TRANSPARENT as i32);
        SetTextColor(memory, TEXT);
        let margin = scaled(16);
        let mut inside = RECT {
            left: margin,
            top: margin,
            right: width - margin,
            bottom: height - margin,
        };
        let format = DT_LEFT | DT_NOPREFIX | DT_WORDBREAK;
        DrawTextW(memory, text.as_ptr(), -1, &mut inside, format);
        BitBlt(screen, 0, 0, width, height, memory, 0, 0, SRCCOPY);

        SelectObject(memory, old_font);
        SelectObject(memory, old_bitmap);
        DeleteObject(font);
        DeleteObject(bitmap);
        DeleteDC(memory);
        EndPaint(window, &paint);
    }
}
