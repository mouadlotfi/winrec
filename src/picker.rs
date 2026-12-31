// ShareX-style region capture overlay (RegionCaptureWindow with annotations disabled).
// Frozen desktop screenshot + 20% dim + window/control hover + magnifier + HUD + quick capture.

use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::{w, Interface, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, ClientToScreen, EndPaint, GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

use crate::capture::{self, CaptureMode, GdiCapture, Rect, WgcCapture};
use crate::gfx::{self, Color, Gfx, IconDef, Paint, TextSpec, UiRect};
use crate::recordbar::EventHandles;
use crate::{log_line, Config};

const CLASS_PICKER: PCWSTR = w!("WinRecPickerV3");
static CLASS_READY: AtomicBool = AtomicBool::new(false);

const MIN_SIZE: f32 = 5.0;
const ACCENT: Color = Color::hex(0x09AAFF);
const HALO: Color = Color::hex(0x000000);
const DIM: Color = Color::argb(0x33000000); // BackgroundDimStrength 20 => 51/255
const INFO_BG: Color = Color::hex(0x272727);
const INFO_BORDER: Color = Color::hex(0x1F1F1F);
const INFO_TEXT: Color = Color::hex(0xD8DADB);

fn rect_valid(r: Rect) -> bool {
    r.w >= 1 && r.h >= 1
}
fn rect_contains(r: Rect, x: i32, y: i32) -> bool {
    r.w > 0 && r.h > 0 && x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h
}
fn intersect(a: Rect, b: Rect) -> Rect {
    let l = a.x.max(b.x);
    let t = a.y.max(b.y);
    let r = (a.x + a.w).min(b.x + b.w);
    let bo = (a.y + a.h).min(b.y + b.h);
    Rect { x: l, y: t, w: (r - l).max(0), h: (bo - t).max(0) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interaction {
    None,
    PendingHover,
    Creating,
}

pub fn pick_region(
    session_events: EventHandles,
    cfg: &Config,
) -> Result<Option<Rect>, Box<dyn std::error::Error + Send + Sync>> {
    let bounds = capture::virtual_screen_rect();
    if bounds.w <= 0 || bounds.h <= 0 {
        return Err("invalid virtual screen bounds".into());
    }
    let pixels = grab_frozen(bounds, cfg.capture_mode)?;
    let windows = detect_windows(bounds);
    log_line(format!(
        "picker: frozen screenshot {}x{} source={} windows={}",
        bounds.w,
        bounds.h,
        if cfg.capture_mode == CaptureMode::Gdi { "gdi" } else { "wgc/gdi" },
        windows.len()
    ));

    let gfx = Gfx::new().map_err(|e| format!("Direct2D init: {e}"))?;
    let mut state = Box::new(State {
        gfx,
        hwnd: HWND::default(),
        rt: None,
        bounds,
        pixels,
        windows,
        hover: None,
        selection: None,
        interaction: Interaction::None,
        press: (0.0, 0.0),
        press_screen: (0, 0),
        cursor: (0, 0),
        cursor_f: (0.0, 0.0),
        scale: 1.0,
        mag_size: 150.0,
        mag_count: 15,
        mag_hidden: false,
        events: session_events,
        result: None,
        done: false,
        suppress_right_release: false,
        last_painted_cursor: (-1, -1),
    });

    unsafe {
        if !CLASS_READY.swap(true, Ordering::SeqCst) {
            crate::ui::register_class(CLASS_PICKER, Some(picker_proc));
        }
        let hinst = crate::ui::module_instance();
        let ptr = (&mut *state) as *mut State;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS_PICKER,
            w!("ShareX - Region capture"),
            WS_POPUP,
            bounds.x,
            bounds.y,
            bounds.w,
            bounds.h,
            None,
            None,
            Some(hinst),
            Some(ptr as *const c_void),
        )
        .map_err(|e| format!("create picker window: {e}"))?;
        state.hwnd = hwnd;
        match state.gfx.hwnd_target(hwnd, bounds.w as u32, bounds.h as u32, 1.0) {
            Ok(rt) => state.rt = Some(rt),
            Err(e) => {
                let _ = DestroyWindow(hwnd);
                return Err(e.into());
            }
        }
        // Initial cursor position and monitor scale.
        let (cx, cy) = crate::ui::cursor_pos();
        state.update_cursor(cx - bounds.x, cy - bounds.y);
        state.update_hover();
        crate::ui::focus_window(hwnd);
        state.paint();
    }

    let mut msg = MSG::default();
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if state.done {
                break;
            }
            if WaitForSingleObject(session_events.stop, 0) == WAIT_OBJECT_0
                || WaitForSingleObject(session_events.toggle, 0) == WAIT_OBJECT_0
                || WaitForSingleObject(session_events.abort, 0) == WAIT_OBJECT_0
            {
                state.cancel();
            }
        }
        if state.done {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    let result = state.result;
    unsafe {
        let _ = DestroyWindow(state.hwnd);
    }
    drop(state);
    Ok(result)
}

fn grab_frozen(bounds: Rect, mode: CaptureMode) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let expected = (bounds.w as usize) * (bounds.h as usize) * 4;
    if mode != CaptureMode::Gdi {
        if let Ok(mut wgc) = WgcCapture::new(bounds, false) {
            let deadline = std::time::Instant::now() + Duration::from_millis(800);
            let mut out = Vec::new();
            while std::time::Instant::now() < deadline {
                match wgc.capture(&mut out) {
                    Ok(true) if out.len() == expected => {
                        wgc.stop();
                        return Ok(out);
                    }
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            wgc.stop();
            log_line("picker: WGC snapshot timed out, falling back to GDI");
        } else {
            log_line("picker: WGC snapshot unavailable, falling back to GDI");
        }
    }
    let mut gdi = GdiCapture::new(bounds, false)?;
    let mut out = Vec::new();
    gdi.capture(&mut out)?;
    if out.len() != expected {
        return Err("GDI screenshot size mismatch".into());
    }
    Ok(out)
}

fn monitor_scale_at(x: i32, y: i32) -> f32 {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut dx = 96u32;
        let mut dy = 96u32;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            dx as f32 / 96.0
        } else {
            1.0
        }
    }
}

fn monitor_rect_at_point(x: i32, y: i32) -> Rect {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            Rect { x: mi.rcMonitor.left, y: mi.rcMonitor.top, w: mi.rcMonitor.right - mi.rcMonitor.left, h: mi.rcMonitor.bottom - mi.rcMonitor.top }
        } else {
            Rect { x: 0, y: 0, w: 1, h: 1 }
        }
    }
}

// ---------------------------------------------------------------------------
// Window / control detection (WindowsRectangleList)
// ---------------------------------------------------------------------------

struct WinEntry {
    is_window: bool,
    rect: Rect,
    #[allow(dead_code)]
    hwnd: HWND,
}

fn detect_windows(screen: Rect) -> Vec<Rect> {
    unsafe {
        let mut handles: Vec<HWND> = Vec::new();
        unsafe extern "system" fn enum_top(hwnd: HWND, lp: LPARAM) -> BOOL {
            let v = &mut *(lp.0 as *mut Vec<HWND>);
            v.push(hwnd);
            BOOL(1)
        }
        let _ = EnumWindows(Some(enum_top), LPARAM((&mut handles as *mut Vec<HWND>) as isize));
        let mut entries: Vec<WinEntry> = Vec::new();
        let mut parent_handles: HashSet<isize> = HashSet::new();
        for hwnd in handles {
            if !IsWindowVisible(hwnd).as_bool() {
                continue;
            }
            let mut cloaked: u32 = 0;
            let _ = DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut c_void,
                std::mem::size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                continue;
            }
            let mut cls = [0u16; 128];
            let n = GetClassNameW(hwnd, &mut cls);
            let cls_name = String::from_utf16_lossy(&cls[..n as usize]);
            if cls_name.eq_ignore_ascii_case("CEF-OSC-WIDGET") {
                continue;
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) != 0 || (ex & WS_EX_NOACTIVATE.0) != 0 {
                continue;
            }
            let mut wr = RECT::default();
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut wr as *mut RECT as *mut c_void,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_err()
            {
                let _ = GetWindowRect(hwnd, &mut wr);
            }
            let wrect = Rect { x: wr.left, y: wr.top, w: wr.right - wr.left, h: wr.bottom - wr.top };
            if wrect.w <= 0 || wrect.h <= 0 {
                continue;
            }
            // Collect child controls intersected with this top-level window.
            if parent_handles.insert(hwnd.0 as isize) {
                let mut kids: Vec<HWND> = Vec::new();
                unsafe extern "system" fn enum_child(h: HWND, lp: LPARAM) -> BOOL {
                    let v = &mut *(lp.0 as *mut Vec<HWND>);
                    v.push(h);
                    BOOL(1)
                }
                let mut clip = wrect;
                let _ = EnumChildWindows(Some(hwnd), Some(enum_child), LPARAM((&mut kids as *mut Vec<HWND>) as isize));
                for kid in kids {
                    if !IsWindowVisible(kid).as_bool() {
                        continue;
                    }
                    let mut kr = RECT::default();
                    if GetWindowRect(kid, &mut kr).is_err() {
                        continue;
                    }
                    let krect = intersect(
                        Rect { x: kr.left, y: kr.top, w: kr.right - kr.left, h: kr.bottom - kr.top },
                        clip,
                    );
                    if krect.w > 0 && krect.h > 0 {
                        entries.push(WinEntry { is_window: false, rect: krect, hwnd: kid });
                    }
                }
                let _ = &mut clip;
            }
            // Client area if it differs from the window frame.
            let mut cr = RECT::default();
            if GetClientRect(hwnd, &mut cr).is_ok() && cr.right > cr.left && cr.bottom > cr.top {
                let mut tl = POINT { x: 0, y: 0 };
                if ClientToScreen(hwnd, &mut tl).as_bool() {
                    let crect = Rect { x: tl.x, y: tl.y, w: cr.right, h: cr.bottom };
                    if crect.x != wrect.x || crect.y != wrect.y || crect.w != wrect.w || crect.h != wrect.h {
                        entries.push(WinEntry { is_window: false, rect: crect, hwnd });
                    }
                }
            }
            entries.push(WinEntry { is_window: true, rect: wrect, hwnd });
        }
        // Drop non-window rects contained by an earlier accepted rect; keep top-level windows.
        let mut result: Vec<Rect> = Vec::new();
        for e in entries {
            if !e.is_window {
                let covered = result.iter().any(|r| {
                    e.rect.x >= r.x && e.rect.y >= r.y && e.rect.x + e.rect.w <= r.x + r.w && e.rect.y + e.rect.h <= r.y + r.h
                });
                if covered {
                    continue;
                }
            }
            // Only keep rects that intersect the virtual screen, clipped to it.
            let clipped = intersect(e.rect, screen);
            if rect_valid(clipped) {
                result.push(clipped);
            }
        }
        result
    }
}

// ---------------------------------------------------------------------------
// Window state
// ---------------------------------------------------------------------------

struct State {
    gfx: Gfx,
    hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    bounds: Rect,
    pixels: Vec<u8>,
    windows: Vec<Rect>, // physical screen rects
    hover: Option<Rect>, // image coords
    selection: Option<Rect>, // image coords
    interaction: Interaction,
    press: (f32, f32),
    press_screen: (i32, i32),
    cursor: (i32, i32),
    cursor_f: (f32, f32),
    scale: f32,
    mag_size: f32,
    mag_count: i32,
    mag_hidden: bool,
    events: EventHandles,
    result: Option<Rect>,
    done: bool,
    suppress_right_release: bool,
    last_painted_cursor: (i32, i32),
}

impl State {
    fn pw(&self) -> i32 {
        self.bounds.w
    }
    fn ph(&self) -> i32 {
        self.bounds.h
    }

    fn clamp_point(&self, p: (f32, f32)) -> (f32, f32) {
        ((p.0.round() as i32).clamp(0, self.pw() - 1) as f32, (p.1.round() as i32).clamp(0, self.ph() - 1) as f32)
    }

    fn update_cursor(&mut self, cx: i32, cy: i32) {
        self.cursor = (cx, cy);
        self.cursor_f = self.clamp_point((cx as f32, cy as f32));
        let sx = self.bounds.x + self.cursor.0;
        let sy = self.bounds.y + self.cursor.1;
        self.scale = monitor_scale_at(sx, sy).max(0.5);
    }

    fn valid_selection(&self) -> Option<Rect> {
        self.selection.filter(|r| r.w >= MIN_SIZE as i32 && r.h >= MIN_SIZE as i32)
    }

    fn active_rect(&self) -> Option<Rect> {
        self.valid_selection().or_else(|| self.hover.filter(|r| r.w > 0 && r.h > 0))
    }

    fn update_hover(&mut self) {
        if self.interaction != Interaction::None || self.valid_selection().is_some() {
            self.hover = None;
            return;
        }
        let sx = self.bounds.x + self.cursor.0;
        let sy = self.bounds.y + self.cursor.1;
        let img = Rect { x: 0, y: 0, w: self.pw(), h: self.ph() };
        self.hover = self
            .windows
            .iter()
            .find(|r| rect_contains(**r, sx, sy))
            .map(|r| intersect(Rect { x: r.x - self.bounds.x, y: r.y - self.bounds.y, w: r.w, h: r.h }, img))
            .filter(|r| r.w > 0 && r.h > 0);
    }

    fn complete(&mut self, rect_img: Rect) {
        let vs = self.bounds;
        let phys = Rect { x: vs.x + rect_img.x, y: vs.y + rect_img.y, w: rect_img.w, h: rect_img.h };
        let clipped = intersect(phys, vs);
        if clipped.w >= 2 && clipped.h >= 2 {
            self.result = Some(clipped);
        } else {
            self.result = None;
        }
        self.done = true;
    }

    fn cancel(&mut self) {
        self.result = None;
        self.done = true;
    }

    fn complete_full(&mut self) {
        self.complete(Rect { x: 0, y: 0, w: self.pw(), h: self.ph() });
    }

    fn complete_active_monitor(&mut self) {
        let sx = self.bounds.x + self.cursor.0;
        let sy = self.bounds.y + self.cursor.1;
        let mr = monitor_rect_at_point(sx, sy);
        let img = intersect(
            Rect { x: mr.x - self.bounds.x, y: mr.y - self.bounds.y, w: mr.w, h: mr.h },
            Rect { x: 0, y: 0, w: self.pw(), h: self.ph() },
        );
        self.complete(img);
    }

    fn try_complete_selection(&mut self) {
        if let Some(s) = self.valid_selection() {
            self.complete(s);
            return;
        }
        if let Some(h) = self.hover {
            self.complete(h);
        }
    }

    fn create_selection(&self, a: (f32, f32), b: (f32, f32), constrain_square: bool) -> Rect {
        let w = self.pw() as f32;
        let h = self.ph() as f32;
        let mut dx = b.0 - a.0;
        let mut dy = b.1 - a.1;
        if constrain_square {
            let side = dx.abs().max(dy.abs());
            let avail_w = if dx < 0.0 { a.0 } else { w - 1.0 - a.0 };
            let avail_h = if dy < 0.0 { a.1 } else { h - 1.0 - a.1 };
            let side = side.min(avail_w).min(avail_h).max(0.0);
            dx = if dx < 0.0 { -side } else { side };
            dy = if dy < 0.0 { -side } else { side };
        }
        let px1 = (a.0 + dx).round().clamp(0.0, w - 1.0);
        let py1 = (a.1 + dy).round().clamp(0.0, h - 1.0);
        let ax = a.0.round().clamp(0.0, w - 1.0);
        let ay = a.1.round().clamp(0.0, h - 1.0);
        let left = ax.min(px1);
        let top = ay.min(py1);
        Rect { x: left as i32, y: top as i32, w: (px1 - ax).abs() as i32 + 1, h: (py1 - ay).abs() as i32 + 1 }
    }

    fn normalize_mag_count(&self, requested: i32) -> i32 {
        let scale = self.scale.max(0.5);
        let max_by_size = ((self.mag_size * scale / 3.0).floor() as i32).clamp(3, 35);
        let mut max = max_by_size;
        if max % 2 == 0 {
            max -= 1;
        }
        let mut c = requested.clamp(3, max.max(3));
        if c % 2 == 0 {
            c = if c < max { c + 1 } else { c - 1 };
        }
        c.max(3)
    }

    fn on_mouse_move(&mut self, lparam: LPARAM, shift: bool, ctrl: bool) {
        // Screen coordinates converted to image pixel coordinates.
        let mut pt = POINT { x: crate::ui::loword(lparam), y: crate::ui::hiword(lparam) };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut pt);
        }
        let ix = pt.x - self.bounds.x;
        let iy = pt.y - self.bounds.y;
        let old_scale = self.scale;
        self.update_cursor(ix, iy);
        let _ = old_scale;
        let p = self.cursor_f;
        match self.interaction {
            Interaction::None => {
                self.update_hover();
            }
            Interaction::PendingHover => {
                let dx = p.0 - self.press.0;
                let dy = p.1 - self.press.1;
                if (dx * dx + dy * dy).sqrt() >= 4.0 {
                    self.interaction = Interaction::Creating;
                    self.selection = Some(self.create_selection(self.press, p, shift));
                    self.hover = None;
                }
            }
            Interaction::Creating => {
                if ctrl && self.selection.is_some() {
                    // Ctrl drag moves the selection while creating (ShareX behavior).
                    let old = self.selection.unwrap();
                    let ndx = p.0 - self.press.0;
                    let ndy = p.1 - self.press.1;
                    let _ = (ndx, ndy);
                    let _ = old;
                }
                self.selection = Some(self.create_selection(self.press, p, shift));
            }
        }
        self.paint();
    }

    fn on_lbutton_down(&mut self, lparam: LPARAM) {
        let mut pt = POINT { x: crate::ui::loword(lparam), y: crate::ui::hiword(lparam) };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut pt);
            SetCapture(self.hwnd);
        }
        let ix = pt.x - self.bounds.x;
        let iy = pt.y - self.bounds.y;
        self.update_cursor(ix, iy);
        self.press = self.cursor_f;
        self.press_screen = (ix, iy);
        self.suppress_right_release = false;
        let hovered = self
            .windows
            .iter()
            .find(|r| rect_contains(**r, pt.x, pt.y))
            .map(|r| intersect(Rect { x: r.x - self.bounds.x, y: r.y - self.bounds.y, w: r.w, h: r.h }, Rect { x: 0, y: 0, w: self.pw(), h: self.ph() }))
            .filter(|r| r.w > 0 && r.h > 0);
        if let Some(h) = hovered {
            self.selection = Some(h);
            self.interaction = Interaction::PendingHover;
        } else {
            self.interaction = Interaction::Creating;
            self.selection = None;
        }
        self.hover = None;
        self.paint();
    }

    fn on_lbutton_up(&mut self, lparam: LPARAM, shift: bool) {
        unsafe {
            let _ = ReleaseCapture();
        }
        if self.interaction == Interaction::None {
            return;
        }
        let inter = self.interaction;
        if inter == Interaction::Creating {
            // Use the release position (the final WM_MOUSEMOVE can be coalesced after WM_LBUTTONUP).
            let mut pt = POINT { x: crate::ui::loword(lparam), y: crate::ui::hiword(lparam) };
            unsafe {
                let _ = ClientToScreen(self.hwnd, &mut pt);
            }
            let ix = pt.x - self.bounds.x;
            let iy = pt.y - self.bounds.y;
            self.update_cursor(ix, iy);
            let sel = self.create_selection(self.press, self.cursor_f, shift);
            if sel.w >= MIN_SIZE as i32 && sel.h >= MIN_SIZE as i32 {
                self.selection = Some(sel);
            }
        }
        self.interaction = Interaction::None;
        if let Some(sel) = self.selection {
            if sel.w >= MIN_SIZE as i32 && sel.h >= MIN_SIZE as i32 {
                // QuickCapture (ShareX default): completing on release.
                self.complete(sel);
                return;
            }
        }
        if inter == Interaction::PendingHover || inter == Interaction::Creating {
            // Invalid drag: fall back to the window under the pointer, if any.
            let (px, py) = self.cursor;
            let sx = self.bounds.x + px;
            let sy = self.bounds.y + py;
            if let Some(r) = self.windows.iter().find(|r| rect_contains(**r, sx, sy)).copied() {
                let h = intersect(Rect { x: r.x - self.bounds.x, y: r.y - self.bounds.y, w: r.w, h: r.h }, Rect { x: 0, y: 0, w: self.pw(), h: self.ph() });
                if h.w >= MIN_SIZE as i32 && h.h >= MIN_SIZE as i32 {
                    self.complete(h);
                    return;
                }
            }
        }
        self.selection = None;
        self.update_hover();
        self.paint();
    }

    fn on_right_button(&mut self) {
        if self.interaction == Interaction::Creating || self.interaction == Interaction::PendingHover {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.interaction = Interaction::None;
            self.selection = None;
            self.suppress_right_release = true;
            self.update_hover();
            self.paint();
        } else {
            self.cancel();
        }
    }

    fn on_wheel(&mut self, delta: i32, ctrl: bool) {
        if delta == 0 {
            return;
        }
        let up = delta > 0;
        if self.mag_hidden {
            if up {
                self.mag_hidden = false;
            }
            self.paint();
            return;
        }
        // Default MagnifierScrollAction = Resize; Ctrl switches to Zoom.
        if ctrl {
            let n = self.normalize_mag_count(self.mag_count + if up { -2 } else { 2 });
            self.mag_count = n;
        } else {
            let cur_size = self.mag_size;
            let cur_count = self.mag_count;
            let count = cur_count + if up { 2 } else { -2 };
            let mut size = ((cur_size / cur_count as f32) * count as f32).round();
            if size < 50.0 && cur_size <= 50.0 {
                self.mag_hidden = true;
                self.paint();
                return;
            }
            size = size.clamp(50.0, 500.0);
            if (size - cur_size).abs() < 0.01 {
                return;
            }
            self.mag_size = size;
            self.mag_count = count.clamp(3, 35);
            self.mag_count = self.normalize_mag_count(self.mag_count);
        }
        self.paint();
    }

    fn on_key(&mut self, vk: u16, shift: bool, ctrl: bool) {
        match vk {
            v if v == VK_SPACE.0 => self.complete_full(),
            v if v == VK_OEM_3.0 => self.complete_active_monitor(),
            v if v == VK_RETURN.0 => self.try_complete_selection(),
            v if v == VK_DELETE.0 => {
                self.selection = None;
                self.interaction = Interaction::None;
                self.update_hover();
                self.paint();
            }
            v if v == VK_LEFT.0 || v == VK_RIGHT.0 || v == VK_UP.0 || v == VK_DOWN.0 => {
                let dist = if shift { 10 } else { 1 };
                let (sx, sy) = (self.bounds.x + self.cursor.0, self.bounds.y + self.cursor.1);
                let nx = sx + if v == VK_LEFT.0 { -dist } else if v == VK_RIGHT.0 { dist } else { 0 };
                let ny = sy + if v == VK_UP.0 { -dist } else if v == VK_DOWN.0 { dist } else { 0 };
                unsafe {
                    let _ = SetCursorPos(nx, ny);
                }
                self.update_cursor(nx - self.bounds.x, ny - self.bounds.y);
                if self.interaction == Interaction::Creating {
                    self.selection = Some(self.create_selection(self.press, self.cursor_f, shift));
                } else {
                    self.update_hover();
                }
                let _ = ctrl;
                self.paint();
                return;
            }
            _ => return,
        }
        self.paint();
    }

    fn on_key_up(&mut self, vk: u16, shift: bool) {
        if vk == VK_ESCAPE.0 {
            self.cancel();
        } else if self.interaction == Interaction::Creating && (vk == VK_SHIFT.0 || vk == VK_LSHIFT.0 || vk == VK_RSHIFT.0) {
            self.selection = Some(self.create_selection(self.press, self.cursor_f, shift));
            self.paint();
        }
    }

    fn info_panel(&self, p: &Paint, text: &str, s: f32) -> (f32, f32, f32, f32, TextSpec) {
        let spec = TextSpec::semi(12.0 * s);
        let (tw, th) = p.gfx.measure(text, &spec, 100000.0);
        let w = tw + 14.0 * s;
        let h = th.max(15.0 * s) + 8.0 * s;
        (w, h, tw, th, spec)
    }

    fn paint(&mut self) {
        let Some(rt) = self.rt.clone() else { return };
        let rt_base: &ID2D1RenderTarget = &rt;
        let p = Paint { rt: rt_base, gfx: &self.gfx };
        unsafe {
            let _ = rt_base.BeginDraw();
            // Clear to black.
            let black = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
            let _ = rt_base.Clear(Some(&black));
        }
        let w = self.pw() as f32;
        let h = self.ph() as f32;
        // 1. Frozen screenshot at 1:1.
        let base_bmp = gfx::create_bgra_bitmap(rt_base, self.pw() as u32, self.ph() as u32, &self.pixels);
        if let Some(bmp) = &base_bmp {
            gfx::draw_bitmap(rt_base, bmp, UiRect::new(0.0, 0.0, w, h), 1.0, None, true);
        }
        // 2. Dim outside active rect.
        let active = self.active_rect();
        if let Some(a) = active {
            let r = a.x as f32;
            let t = a.y as f32;
            let rr = (a.x + a.w) as f32;
            let bb = (a.y + a.h) as f32;
            p.fill_rect(UiRect::new(0.0, 0.0, w, t), DIM);
            p.fill_rect(UiRect::new(0.0, t, r, bb - t), DIM);
            p.fill_rect(UiRect::new(rr, t, w - rr, bb - t), DIM);
            p.fill_rect(UiRect::new(0.0, bb, w, h - bb), DIM);
        } else {
            p.fill_rect(UiRect::new(0.0, 0.0, w, h), DIM);
        }
        // 3. Ant outline (solid accent + black ant dashes), centered crosshair.
        if let Some(a) = active {
            draw_ant_rect(&p, a.x as f32, a.y as f32, a.w as f32, a.h as f32);
            if self.valid_selection().is_some() {
                let cx = (a.x as f32 + a.w as f32 / 2.0).floor() as i32;
                let cy = (a.y as f32 + a.h as f32 / 2.0).floor() as i32;
                // Halo pixel cross at center-1, accent cross at center.
                p.fill_rect(UiRect::new((cx - 1 - 10) as f32, (cy - 1) as f32, 21.0, 1.0), HALO);
                p.fill_rect(UiRect::new((cx - 1) as f32, (cy - 1 - 10) as f32, 1.0, 21.0), HALO);
                p.fill_rect(UiRect::new((cx - 10) as f32, cy as f32, 21.0, 1.0), ACCENT);
                p.fill_rect(UiRect::new(cx as f32, (cy - 10) as f32, 1.0, 21.0), ACCENT);
            }
        }

        // 4. HUD: magnifier + pointer info, selection info.
        let s = self.scale.max(0.5);
        // Monitor bounds containing the pointer (image coords).
        let pointer_screen = (self.bounds.x + self.cursor.0, self.bounds.y + self.cursor.1);
        let mon = monitor_rect_at_point(pointer_screen.0, pointer_screen.1);
        let area = intersect(
            Rect { x: mon.x - self.bounds.x, y: mon.y - self.bounds.y, w: mon.w, h: mon.h },
            Rect { x: 0, y: 0, w: self.pw(), h: self.ph() },
        );
        let area = UiRect::new(area.x as f32, area.y as f32, area.w as f32, area.h as f32);

        // Pointer info text: "X: sx Y: sy" (screen coordinates).
        let sx = self.bounds.x + self.cursor.0;
        let sy = self.bounds.y + self.cursor.1;
        let pointer_text = format!("X: {sx} Y: {sy}");
        let (pw_info, ph_info, _, _, pinfo_spec) = self.info_panel(&p, &pointer_text, s);

        if !self.mag_hidden {
            // Panel dimensions.
            let outer = (self.mag_size + 2.0) * s;
            let inner_r = (self.mag_size / 2.0) * s;
            let outer_r = outer / 2.0;
            let spacing = 10.0 * s;
            let panel_w = outer.max(pw_info);
            let panel_h = outer + spacing + ph_info;
            let offset = 18.0 * s;
            let px = self.cursor_f.0;
            let py = self.cursor_f.1;
            let mut x = px + offset;
            let mut y = py + offset;
            if x + panel_w > area.right() {
                x = px - panel_w - offset;
            }
            if y + panel_h > area.bottom() {
                y = py - panel_h - offset;
            }
            let x = x.round().clamp(area.x, (area.right() - panel_w).max(area.x));
            let y = y.round().clamp(area.y, (area.bottom() - panel_h).max(area.y));
            let cx = x + panel_w / 2.0;
            let cy = y + outer_r;

            // Outer white ring (152 DIP) then clipped inner content (150 DIP).
            p.fill_ellipse(cx, cy, outer_r, outer_r, Color::hex(0xFFFFFF));

            // Build magnifier texture from the screenshot around the cursor (edge clamped).
            let count = self.mag_count.max(3);
            let radius = count / 2;
            let mut tex = vec![0u8; (count * count * 4) as usize];
            let wipe = (self.pw() as usize) * 22;
            let _ = wipe;
            let center_x = self.cursor_f.0.round() as i32;
            let center_y = self.cursor_f.1.round() as i32;
            for yy in 0..count {
                let syy = (center_y + yy - radius).clamp(0, self.ph() - 1) as usize;
                for xx in 0..count {
                    let sxx = (center_x + xx - radius).clamp(0, self.pw() - 1) as usize;
                    let src = (syy * self.pw() as usize + sxx) * 4;
                    let dst = ((yy * count + xx) * 4) as usize;
                    if src + 4 <= self.pixels.len() && dst + 4 <= tex.len() {
                        tex[dst..dst + 4].copy_from_slice(&self.pixels[src..src + 4]);
                    }
                }
            }
            // Clip to the circular content using a D2D layer with an ellipse mask.
            let clip_res = unsafe {
                let ellipse = D2D1_ELLIPSE {
                    point: Vector2 { X: cx, Y: cy },
                    radiusX: inner_r,
                    radiusY: inner_r,
                };
                match self.gfx.d2d.CreateEllipseGeometry(&ellipse) {
                    Ok(geo) => {
                        let layer_params = D2D1_LAYER_PARAMETERS {
                            contentBounds: D2D_RECT_F {
                                left: cx - inner_r,
                                top: cy - inner_r,
                                right: cx + inner_r,
                                bottom: cy + inner_r,
                            },
                            geometricMask: ManuallyDrop::new(geo.cast::<ID2D1Geometry>().ok()),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: Matrix3x2::identity(),
                            opacity: 1.0,
                            opacityBrush: ManuallyDrop::new(None),
                            layerOptions: D2D1_LAYER_OPTIONS_NONE,
                        };
                        let layer = rt_base.CreateLayer(None).ok();
                        if let Some(layer) = layer {
                            rt_base.PushLayer(&layer_params, &layer);
                            {
                                if let Some(mag_bmp) = gfx::create_bgra_bitmap(rt_base, count as u32, count as u32, &tex) {
                                    let dst = UiRect::new(cx - inner_r, cy - inner_r, inner_r * 2.0, inner_r * 2.0);
                                    gfx::draw_bitmap(rt_base, &mag_bmp, dst, 1.0, None, true);
                                }
                                draw_magnifier_grid(&p, cx, cy, inner_r, count);
                                let _ = rt_base.PopLayer();
                            }
                        }
                        true
                    }
                    Err(_) => false,
                }
            };
            if !clip_res {
                if let Some(mag_bmp) = gfx::create_bgra_bitmap(rt_base, count as u32, count as u32, &tex) {
                    let dst = UiRect::new(cx - inner_r, cy - inner_r, inner_r * 2.0, inner_r * 2.0);
                    gfx::draw_bitmap(rt_base, &mag_bmp, dst, 1.0, None, true);
                }
            }
            // Black inner ring, 1 DIP.
            p.stroke_ellipse(cx, cy, inner_r, inner_r, Color::hex(0x000000), 1.0 * s);

            // Pointer info pill centered under the magnifier.
            let info_x = x + (panel_w - pw_info) / 2.0;
            let info_y = y + outer + spacing;
            draw_info_pill(&p, info_x, info_y, pw_info, ph_info, s, &pointer_text, pinfo_spec);
        } else {
            // No magnifier (scrolled away): keep the pointer pill next to the cursor.
            let offset = 18.0 * s;
            let info_x = (self.cursor_f.0 + offset).round().clamp(area.x, (area.right() - pw_info).max(area.x));
            let info_y = (self.cursor_f.1 + offset).round().clamp(area.y, (area.bottom() - ph_info).max(area.y));
            draw_info_pill(&p, info_x, info_y, pw_info, ph_info, s, &pointer_text, pinfo_spec);
        }

        // Selection info pill (size/position of selection or hovered window).
        if let Some(a) = active {
            let selx = self.bounds.x + a.x;
            let sely = self.bounds.y + a.y;
            let text = format!("X: {selx} Y: {sely} W: {} H: {}", a.w, a.h);
            let (sw, sh, _, _, spec) = self.info_panel(&p, &text, s);
            let anchor_mon = monitor_rect_at_point(selx, self.bounds.y + a.y + a.h - 1);
            let mut ar = intersect(
                Rect { x: anchor_mon.x - self.bounds.x, y: anchor_mon.y - self.bounds.y, w: anchor_mon.w, h: anchor_mon.h },
                Rect { x: 0, y: 0, w: self.pw(), h: self.ph() },
            );
            if ar.w <= 0 || ar.h <= 0 {
                ar = Rect { x: 0, y: 0, w: self.pw(), h: self.ph() };
            }
            let mut x = a.x as f32;
            let mut y = (a.y + a.h) as f32 + 8.0 * s;
            if y + sh > (ar.y + ar.h) as f32 {
                let top_mon = monitor_rect_at_point(selx, self.bounds.y + a.y);
                let ar2 = intersect(
                    Rect { x: top_mon.x - self.bounds.x, y: top_mon.y - self.bounds.y, w: top_mon.w, h: top_mon.h },
                    Rect { x: 0, y: 0, w: self.pw(), h: self.ph() },
                );
                x = a.x as f32;
                y = a.y as f32 - sh;
                let ar_use = if ar2.w > 0 { ar2 } else { ar };
                x = x.clamp(ar_use.x as f32, ((ar_use.x + ar_use.w) as f32 - sw).max(ar_use.x as f32));
                y = y.clamp(ar_use.y as f32, ((ar_use.y + ar_use.h) as f32 - sh).max(ar_use.y as f32));
            } else {
                x = x.clamp(ar.x as f32, ((ar.x + ar.w) as f32 - sw).max(ar.x as f32));
                y = y.clamp(ar.y as f32, ((ar.y + ar.h) as f32 - sh).max(ar.y as f32));
            }
            draw_info_pill(&p, x, y, sw, sh, s, &text, spec);
        }

        unsafe {
            let _ = rt_base.EndDraw(None, None);
        }
        self.last_painted_cursor = self.cursor;
    }
}

fn draw_info_pill(p: &Paint, x: f32, y: f32, w: f32, h: f32, s: f32, text: &str, spec: TextSpec) {
    let r = UiRect::new(x, y, w, h);
    p.fill_round_rect(r, 5.0 * s, INFO_BG);
    p.stroke_round_rect(UiRect::new(x + 0.5, y + 0.5, w - 1.0, h - 1.0), 5.0 * s, INFO_BORDER, 1.0);
    p.text(
        text,
        UiRect::new(x + 7.0 * s, y + 4.0 * s, w - 14.0 * s, h - 8.0 * s),
        TextSpec::semi(12.0 * s).align(gfx::Align::Center),
        INFO_TEXT,
    );
    let _ = spec;
}

fn draw_ant_rect(p: &Paint, x: f32, y: f32, w: f32, h: f32) {
    let left = x + 0.5;
    let top = y + 0.5;
    let right = x + w - 0.5;
    let bottom = y + h - 0.5;
    if right <= left || bottom <= top {
        return;
    }
    let r = UiRect::new(left, top, right - left, bottom - top);
    p.stroke_rect(r, ACCENT, 1.0);
    let dash = Color::argb(0xE6000000);
    p.dashed_line(left, top, right, top, dash, 1.0, &[5.0, 5.0], 0.0);
    p.dashed_line(left, top, left, bottom, dash, 1.0, &[5.0, 5.0], 0.0);
    p.dashed_line(right, top, right, bottom, dash, 1.0, &[5.0, 5.0], 0.0);
    p.dashed_line(left, bottom, right, bottom, dash, 1.0, &[5.0, 5.0], 0.0);
}

fn draw_magnifier_grid(p: &Paint, cx: f32, cy: f32, r: f32, count: i32) {
    let left = cx - r;
    let top = cy - r;
    let size = r * 2.0;
    let cell = size / count as f32;
    let grid = Color::rgba(0.0, 0.0, 0.0, 75.0 / 255.0); // 75/255 black
    for i in 1..count {
        let x = left + i as f32 * cell;
        p.fill_rect(UiRect::new(x - 0.5, top, 1.0, size), grid);
        let y = top + i as f32 * cell;
        p.fill_rect(UiRect::new(left, y - 0.5, size, 1.0), grid);
    }
    let center = count / 2;
    let cl = left + center as f32 * cell;
    let ct = top + center as f32 * cell;
    let cr = cl + cell;
    let cb = ct + cell;
    // Accent quarter outlines around the center pixel at 75/255 opacity.
    let accent = ACCENT.fade(75.0 / 255.0);
    p.fill_rect(UiRect::new(left, ct, cl - left, 1.0), accent);
    p.fill_rect(UiRect::new(cr, ct, left + size - cr, 1.0), accent);
    p.fill_rect(UiRect::new(cl, top, 1.0, ct - top), accent);
    p.fill_rect(UiRect::new(cl, cb, 1.0, top + size - cb), accent);
    // Black outline around the center pixel.
    let black = Color::hex(0x000000);
    p.fill_rect(UiRect::new(cl - 1.0, ct - 1.0, cell + 2.0, 1.0), black);
    p.fill_rect(UiRect::new(cl - 1.0, cb, cell + 2.0, 1.0), black);
    p.fill_rect(UiRect::new(cl - 1.0, ct - 1.0, 1.0, cell + 2.0), black);
    p.fill_rect(UiRect::new(cr, ct - 1.0, 1.0, cell + 2.0), black);
    let _ = (IconDef { prims: &[], slash: false });
}

unsafe extern "system" fn picker_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if let Some(st) = state_of(hwnd) {
                st.paint();
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(st) = state_of(hwnd) {
                let shift = crate::ui::shift_down();
                let ctrl = crate::ui::ctrl_down();
                st.on_mouse_move(lp, shift, ctrl);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(st) = state_of(hwnd) {
                st.on_lbutton_down(lp);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(st) = state_of(hwnd) {
                st.on_lbutton_up(lp, crate::ui::shift_down());
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            if let Some(st) = state_of(hwnd) {
                st.try_complete_selection();
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN | WM_RBUTTONUP => {
            if let Some(st) = state_of(hwnd) {
                st.on_right_button();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            if let Some(st) = state_of(hwnd) {
                let delta = crate::ui::wheel_delta(wp);
                let ctrl = crate::ui::ctrl_down();
                st.on_wheel(delta, ctrl);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(st) = state_of(hwnd) {
                let vk = wp.0 as u16;
                let shift = crate::ui::shift_down();
                let ctrl = crate::ui::ctrl_down();
                st.on_key(vk, shift, ctrl);
            }
            LRESULT(0)
        }
        WM_KEYUP => {
            if let Some(st) = state_of(hwnd) {
                let vk = wp.0 as u16;
                let shift = crate::ui::shift_down();
                st.on_key_up(vk, shift);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cur = LoadCursorW(None, IDC_CROSS).unwrap_or_default();
            SetCursor(Some(cur));
            LRESULT(1)
        }
        WM_CLOSE => {
            if let Some(st) = state_of(hwnd) {
                st.cancel();
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn state_of(hwnd: HWND) -> Option<&'static mut State> {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut State;
    if p.is_null() {
        None
    } else {
        Some(unsafe { &mut *p })
    }
}

