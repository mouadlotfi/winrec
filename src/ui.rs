// Shared Win32 helpers for the custom-drawn ShareX-style UI.

use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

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

pub fn exclude_from_capture(hwnd: HWND, enabled: bool) {
    unsafe {
        let affinity = if enabled {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        match SetWindowDisplayAffinity(hwnd, affinity) {
            Ok(()) => crate::log::log_line(format!("ui: capture exclusion {}", if enabled { "enabled" } else { "disabled" })),
            Err(e) => crate::log::log_line(format!("ui: SetWindowDisplayAffinity failed: {e}")),
        }
    }
}

pub fn loword(l: LPARAM) -> i32 {
    ((l.0 as u32) & 0xffff) as i16 as i32
}

pub fn hiword(l: LPARAM) -> i32 {
    (((l.0 as u32) >> 16) & 0xffff) as i16 as i32
}

pub const WM_MOUSE_LEAVE: u32 = 0x02A3;

pub fn wheel_delta(w: WPARAM) -> i32 {
    hiword(LPARAM(w.0 as isize))
}
