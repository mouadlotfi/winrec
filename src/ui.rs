// Shared Win32 helpers for the custom-drawn ShareX-style UI.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn module_instance() -> HINSTANCE {
    unsafe {
        let h = GetModuleHandleW(None).unwrap_or(HMODULE(std::ptr::null_mut()));
        HINSTANCE(h.0)
    }
}

pub unsafe fn register_class(name: PCWSTR, proc: WNDPROC) -> bool {
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: proc,
        hInstance: module_instance(),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        hbrBackground: HBRUSH(std::ptr::null_mut()),
        lpszClassName: name,
        ..Default::default()
    };
    RegisterClassExW(&wc) != 0
}

pub fn init_process_dpi() {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
}

pub unsafe fn scale_of(hwnd: HWND) -> f32 {
    let dpi = GetDpiForWindow(hwnd);
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

pub fn cursor_pos() -> (i32, i32) {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        (p.x, p.y)
    }
}

pub fn shift_down() -> bool {
    unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
}

pub fn ctrl_down() -> bool {
    unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 }
}

pub fn key_down(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

pub fn client_to_screen(hwnd: HWND, x: i32, y: i32) -> (i32, i32) {
    unsafe {
        let mut p = POINT { x, y };
        let _ = ClientToScreen(hwnd, &mut p);
        (p.x, p.y)
    }
}

pub fn set_topmost(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

pub fn show_noactivate(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        set_topmost(hwnd);
    }
}

pub fn focus_window(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

pub fn destroy(hwnd: HWND) {
    unsafe {
        if !hwnd.0.is_null() && IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Keep the topmost z-order: ShareX bars are Topmost and should stay above other topmost windows.
pub fn raise(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Exclude a window from capture (used for the recording bar and region border on Win10 2004+).
pub fn exclude_from_capture(hwnd: HWND, enabled: bool) {
    unsafe {
        let affinity = if enabled {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        match SetWindowDisplayAffinity(hwnd, affinity) {
            Ok(()) => crate::log_line("ui: capture exclusion enabled"),
            Err(e) => crate::log_line(format!("ui: SetWindowDisplayAffinity failed: {e}")),
        }
    }
}

pub fn monitor_scale_at(x: i32, y: i32) -> f32 {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            // Use the primary DPI / system DPI as fallback; precise per-monitor DPI comes from GetDpiForWindow.
            let _ = mi;
        }
    }
    // GetDpiForWindow requires a window; callers re-query after creation.
    let _ = GetDpiForMonitorShim;
    let scale = unsafe {
        let hdc = GetDC(None);
        let dpi = GetDeviceCaps(Some(hdc), LOGPIXELSX);
        ReleaseDC(None, hdc);
        if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 }
    };
    scale
}

struct GetDpiForMonitorShim;

// -- small geometry helpers --------------------------------------------------

pub fn clamp_i(v: i32, lo: i32, hi: i32) -> i32 {
    if hi < lo {
        lo
    } else {
        v.max(lo).min(hi)
    }
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// -- pointer helpers ---------------------------------------------------------

pub fn loword(l: LPARAM) -> i32 {
    ((l.0 as u32) & 0xffff) as i16 as i32
}

pub fn hiword(l: LPARAM) -> i32 {
    (((l.0 as u32) >> 16) & 0xffff) as i16 as i32
}

pub fn wheel_delta(w: WPARAM) -> i32 {
    (((w.0 as u32) >> 16) & 0xffff) as i16 as i32
}

pub fn pi32(ptr: *const c_void) -> isize {
    ptr as isize
}

pub fn wndproc_state<T>(hwnd: HWND) -> Option<&'static mut T> {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut T;
    if p.is_null() {
        None
    } else {
        Some(unsafe { &mut *p })
    }
}

pub unsafe fn set_wndproc_state<T>(hwnd: HWND, state: *mut T) {
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
}

pub const WM_APP_REFRESH: u32 = WM_APP + 1;

static _ONCE: OnceLock<()> = OnceLock::new();
pub fn init_once() {
    let _ = _ONCE.get_or_init(|| ());
}

pub fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

pub fn pcwstr(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

pub const CLASS_PICKER: PCWSTR = w!("WinRecPickerV3");
