use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::monitor::Monitor as WcMonitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

use crate::log::log_line;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, other: &Rect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        self.w > 0 && self.h > 0 && x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn is_valid(&self) -> bool {
        self.w >= 1 && self.h >= 1
    }
    pub fn intersection(a: Rect, b: Rect) -> Rect {
        let l = a.x.max(b.x);
        let t = a.y.max(b.y);
        let r = a.right().min(b.right());
        let bo = a.bottom().min(b.bottom());
        Rect { x: l, y: t, w: (r - l).max(0), h: (bo - t).max(0) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    Auto,
    Wgc,
    Gdi,
}

// ---------------------------------------------------------------------------
// GDI fallback capture
// ---------------------------------------------------------------------------

pub struct GdiCapture {
    screen_dc: HDC,
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    pub rect: Rect,
    pub len: usize,
    cursor: bool,
    cursor_error_logged: bool,
}

unsafe impl Send for GdiCapture {}

impl GdiCapture {
    pub fn new(rect: Rect, with_cursor: bool) -> Result<Self> {
        if rect.w <= 0 || rect.h <= 0 {
            return Err("invalid capture rectangle".into());
        }
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err("GetDC failed".into());
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err("CreateCompatibleDC failed".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: rect.w,
                    // Negative height = top-down DIB, matching WGC's BGRA layout.
                    biHeight: -rect.h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: (rect.w * rect.h * 4) as u32,
                    ..Default::default()
                },
                bmiColors: [RGBQUAD::default(); 1],
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap =
                match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = DeleteDC(mem_dc);
                        let _ = ReleaseDC(None, screen_dc);
                        return Err(e.into());
                    }
                };
            let old_bitmap = SelectObject(mem_dc, HGDIOBJ(bitmap.0));
            let len = (rect.w as usize) * (rect.h as usize) * 4;
            Ok(Self {
                screen_dc,
                mem_dc,
                bitmap,
                old_bitmap,
                bits: bits as *mut u8,
                rect,
                len,
                cursor: with_cursor,
                cursor_error_logged: false,
            })
        }
    }

    /// Captures one frame into `out` (top-down BGRA).
    pub fn capture(&mut self, out: &mut Vec<u8>) -> Result<()> {
        unsafe {
            BitBlt(
                self.mem_dc,
                0,
                0,
                self.rect.w,
                self.rect.h,
                Some(self.screen_dc),
                self.rect.x,
                self.rect.y,
                SRCCOPY,
            )?;
            if self.cursor {
                self.draw_cursor();
            }
            out.resize(self.len, 0);
            std::ptr::copy_nonoverlapping(self.bits, out.as_mut_ptr(), self.len);
        }
        Ok(())
    }

    unsafe fn draw_cursor(&mut self) {
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if let Err(e) = GetCursorInfo(&mut ci) {
            if !self.cursor_error_logged {
                self.cursor_error_logged = true;
                log_line(format!("cursor: GetCursorInfo failed: {e}"));
            }
            return;
        }
        if (ci.flags.0 & CURSOR_SHOWING.0) == 0 || ci.hCursor.0.is_null() {
            return;
        }
        let hicon = HICON(ci.hCursor.0);
        let mut ii = ICONINFO::default();
        if let Err(e) = GetIconInfo(hicon, &mut ii) {
            if !self.cursor_error_logged {
                self.cursor_error_logged = true;
                log_line(format!("cursor: GetIconInfo failed: {e}"));
            }
            return;
        }
        let x = ci.ptScreenPos.x - self.rect.x - ii.xHotspot as i32;
        let y = ci.ptScreenPos.y - self.rect.y - ii.yHotspot as i32;
        let res = DrawIconEx(self.mem_dc, x, y, hicon, 0, 0, 0, None, DI_NORMAL);
        if let Err(e) = res {
            if !self.cursor_error_logged {
                self.cursor_error_logged = true;
                log_line(format!("cursor: DrawIconEx failed: {e}"));
            }
        }
        // DrawIconEx is GDI-batched; flush before reading the DIB bits directly.
        let _ = GdiFlush();
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        }
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
        }
    }
}

impl Drop for GdiCapture {
    fn drop(&mut self) {
        unsafe {
            if !self.old_bitmap.is_invalid() {
                SelectObject(self.mem_dc, self.old_bitmap);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            }
            let _ = DeleteDC(self.mem_dc);
            let _ = ReleaseDC(None, self.screen_dc);
        }
    }
}

// ---------------------------------------------------------------------------
// Windows Graphics Capture (WGC) capture via windows-capture
// ---------------------------------------------------------------------------

struct WgcFlags {
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    latest: Arc<Mutex<Option<Vec<u8>>>>,
    error_logged: Arc<AtomicBool>,
}

struct WgcHandler {
    flags: WgcFlags,
    scratch: Vec<u8>,
}

impl GraphicsCaptureApiHandler for WgcHandler {
    type Flags = WgcFlags;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> std::result::Result<Self, Self::Error> {
        Ok(Self {
            flags: ctx.flags,
            scratch: Vec::new(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _control: InternalCaptureControl,
    ) -> std::result::Result<(), Self::Error> {
        let f = &self.flags;
        let end_x = f.crop_x + f.crop_w;
        let end_y = f.crop_y + f.crop_h;
        match frame.buffer_crop(f.crop_x, f.crop_y, end_x, end_y) {
            Ok(buf) => {
                if buf.width() != f.crop_w || buf.height() != f.crop_h {
                    if !f.error_logged.swap(true, Ordering::Relaxed) {
                        log_line(format!(
                            "wgc: unexpected frame size {}x{} (wanted {}x{})",
                            buf.width(),
                            buf.height(),
                            f.crop_w,
                            f.crop_h
                        ));
                    }
                    return Ok(());
                }
                let bytes = buf.as_nopadding_buffer(&mut self.scratch);
                let expected = (f.crop_w as usize) * (f.crop_h as usize) * 4;
                if bytes.len() == expected {
                    if let Ok(mut slot) = f.latest.lock() {
                        *slot = Some(bytes.to_vec());
                    }
                }
            }
            Err(e) => {
                if !f.error_logged.swap(true, Ordering::Relaxed) {
                    log_line(format!("wgc: buffer_crop failed: {e}"));
                }
            }
        }
        Ok(())
    }

    fn on_closed(&mut self) -> std::result::Result<(), Self::Error> {
        log_line("wgc: capture item closed");
        Ok(())
    }
}

pub struct WgcCapture {
    control: Option<CaptureControl<WgcHandler, Box<dyn std::error::Error + Send + Sync>>>,
    latest: Arc<Mutex<Option<Vec<u8>>>>,
    last: Vec<u8>,
    len: usize,
}

impl WgcCapture {
    pub fn new(rect: Rect, with_cursor: bool) -> Result<Self> {
        if rect.w <= 0 || rect.h <= 0 || rect.w % 2 != 0 || rect.h % 2 != 0 {
            return Err("invalid region for WGC".into());
        }
        let (mon_rect, device_name) = monitor_info_for_rect(rect)?;
        if !mon_rect.contains(&rect) {
            return Err("region spans more than one monitor".into());
        }
        let crop_x = (rect.x - mon_rect.x) as u32;
        let crop_y = (rect.y - mon_rect.y) as u32;
        let crop_w = rect.w as u32;
        let crop_h = rect.h as u32;
        if crop_w < 2 || crop_h < 2 {
            return Err("region too small for WGC".into());
        }

        let monitors = WcMonitor::enumerate().map_err(|e| format!("enumerate monitors: {e}"))?;
        let mut target = None;
        for m in monitors {
            if let Ok(name) = m.device_name() {
                if name.eq_ignore_ascii_case(&device_name) {
                    target = Some(m);
                    break;
                }
            }
        }
        let monitor = target.ok_or_else(|| format!("WGC monitor {device_name} not found"))?;

        let latest: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
        let error_logged = Arc::new(AtomicBool::new(false));
        let flags = WgcFlags {
            crop_x,
            crop_y,
            crop_w,
            crop_h,
            latest: latest.clone(),
            error_logged,
        };

        let border_mode = if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
            DrawBorderSettings::WithoutBorder
        } else {
            DrawBorderSettings::Default
        };
        let cursor_mode = if with_cursor {
            CursorCaptureSettings::WithCursor
        } else {
            CursorCaptureSettings::WithoutCursor
        };

        let make_settings = |mon: WcMonitor,
                             cursor: CursorCaptureSettings,
                             border: DrawBorderSettings,
                             f: WgcFlags| {
            Settings::new(
                mon,
                cursor,
                border,
                SecondaryWindowSettings::Default,
                MinimumUpdateIntervalSettings::Default,
                DirtyRegionSettings::Default,
                ColorFormat::Bgra8,
                f,
            )
        };

        let mut settings = make_settings(monitor, cursor_mode, border_mode, flags);
        let control = match WgcHandler::start_free_threaded(settings) {
            Ok(c) => c,
            Err(e) => {
                // Older systems may not allow changing cursor capture settings.
                let fallback_cursor = CursorCaptureSettings::Default;
                let fallback_border = if border_mode == DrawBorderSettings::WithoutBorder {
                    DrawBorderSettings::Default
                } else {
                    border_mode
                };
                log_line(format!(
                    "wgc: start failed ({e}), retrying with default cursor/border settings"
                ));
                // Rebuild flags because `flags` was moved into the failed attempt.
                let retry_flags = WgcFlags {
                    crop_x,
                    crop_y,
                    crop_w,
                    crop_h,
                    latest: latest.clone(),
                    error_logged: Arc::new(AtomicBool::new(false)),
                };
                settings = make_settings(monitor, fallback_cursor, fallback_border, retry_flags);
                WgcHandler::start_free_threaded(settings)
                    .map_err(|e2| format!("WGC start failed: {e2}"))?
            }
        };

        // Wait for the first frame so init failures surface as a fallback trigger.
        let deadline = Instant::now() + Duration::from_secs(2);
        let got_first = loop {
            if latest.lock().map(|g| g.is_some()).unwrap_or(false) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        if !got_first {
            let _ = control.stop();
            return Err("WGC delivered no frame within 2s".into());
        }

        log_line(format!(
            "capture: WGC monitor={device_name} crop={},{} {}x{} cursor={} border={}",
            crop_x,
            crop_y,
            crop_w,
            crop_h,
            with_cursor,
            GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false)
        ));

        Ok(Self {
            control: Some(control),
            latest,
            last: Vec::new(),
            len: (rect.w as usize) * (rect.h as usize) * 4,
        })
    }

    /// Copies the newest WGC frame (or the previous one if the desktop is static).
    /// Returns true when a new frame was delivered.
    pub fn capture(&mut self, out: &mut Vec<u8>) -> Result<bool> {
        let mut new_frame = false;
        if let Ok(mut slot) = self.latest.lock() {
            if let Some(data) = slot.take() {
                if data.len() == self.len {
                    self.last = data;
                    new_frame = true;
                }
            }
        }
        if self.last.len() != self.len {
            return Ok(false);
        }
        out.clear();
        out.extend_from_slice(&self.last);
        Ok(new_frame)
    }

    pub fn stop(&mut self) {
        if let Some(control) = self.control.take() {
            if let Err(e) = control.stop() {
                log_line(format!("wgc: stop failed: {e}"));
            }
        }
    }
}

impl Drop for WgcCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---------------------------------------------------------------------------
// Unified capture source
// ---------------------------------------------------------------------------

pub enum CaptureSource {
    Gdi(GdiCapture),
    Wgc(WgcCapture),
}

impl CaptureSource {
    pub fn new(rect: Rect, with_cursor: bool, mode: CaptureMode) -> Result<Self> {
        if mode != CaptureMode::Gdi {
            match WgcCapture::new(rect, with_cursor) {
                Ok(w) => return Ok(Self::Wgc(w)),
                Err(e) => {
                    if mode == CaptureMode::Wgc {
                        return Err(format!("WGC capture failed: {e}").into());
                    }
                    log_line(format!("capture: WGC unavailable, using GDI fallback: {e}"));
                }
            }
        }
        let g = GdiCapture::new(rect, with_cursor)?;
        log_line(format!(
            "capture: GDI region={},{} {}x{} cursor={}",
            rect.x, rect.y, rect.w, rect.h, with_cursor
        ));
        Ok(Self::Gdi(g))
    }

    /// `Ok(true)` means `out` has a freshly captured frame; `Ok(false)` means no new
    /// frame is available yet (WGC on a static screen) and caller should reuse its
    /// previous output.
    pub fn capture(&mut self, out: &mut Vec<u8>) -> Result<bool> {
        match self {
            Self::Gdi(g) => {
                g.capture(out)?;
                Ok(true)
            }
            Self::Wgc(w) => w.capture(out),
        }
    }

}

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

pub fn monitor_rect_at_point(x: i32, y: i32) -> Rect {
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

pub fn monitor_scale_at(x: i32, y: i32) -> f32 {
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

pub fn virtual_screen_rect() -> Rect {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        Rect { x, y, w, h }
    }
}

pub fn monitor_rect_at_cursor() -> Result<Rect> {
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt)?;
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        Ok(monitor_info(hmon)?.0)
    }
}

pub fn primary_monitor_rect() -> Result<Rect> {
    unsafe {
        let pt = POINT::default();
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        Ok(monitor_info(hmon)?.0)
    }
}


fn monitor_info(hmon: HMONITOR) -> Result<(Rect, String)> {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut MONITORINFO).as_bool() {
            return Err("GetMonitorInfoW failed".into());
        }
        let r: RECT = mi.monitorInfo.rcMonitor;
        let name = String::from_utf16_lossy(
            &mi.szDevice[..mi.szDevice.iter().position(|&c| c == 0).unwrap_or(32)],
        );
        Ok((
            Rect {
                x: r.left,
                y: r.top,
                w: r.right - r.left,
                h: r.bottom - r.top,
            },
            name,
        ))
    }
}

pub fn monitor_work_area_for_rect(rect: Rect) -> Option<Rect> {
    let cx = rect.x + rect.w / 2;
    let cy = rect.y + rect.h / 2;
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: cx, y: cy }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut MONITORINFO).as_bool() {
            return None;
        }
        let r: RECT = mi.monitorInfo.rcWork;
        Some(Rect {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        })
    }
}

fn monitor_info_for_rect(rect: Rect) -> Result<(Rect, String)> {
    let cx = rect.x + rect.w / 2;
    let cy = rect.y + rect.h / 2;
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: cx, y: cy }, MONITOR_DEFAULTTONEAREST);
        monitor_info(hmon)
    }
}

pub fn clamp_even_rect(r: Rect, bounds: Rect) -> Option<Rect> {
    let left = r.x.max(bounds.x);
    let top = r.y.max(bounds.y);
    let right = r.right().min(bounds.right());
    let bottom = r.bottom().min(bounds.bottom());
    let w = (right - left) & !1;
    let h = (bottom - top) & !1;
    if w < 2 || h < 2 {
        None
    } else {
        Some(Rect {
            x: left,
            y: top,
            w,
            h,
        })
    }
}
