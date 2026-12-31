// ShareX-style tooltip popup (layered, non-activating).

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::gfx::{Gfx, Layer, TextSpec, UiRect};
use crate::theme;

const CLASS_TIP: PCWSTR = w!("WinRecTooltipV1");
static CLASS_READY: AtomicBool = AtomicBool::new(false);

pub struct Tooltip {
    hwnd: HWND,
    layer: Option<Layer>,
    w_px: i32,
    h_px: i32,
    x: i32,
    y: i32,
    visible: bool,
}

impl Tooltip {
    pub fn new(gfx: &Gfx, scale: f32) -> Option<Self> {
        unsafe {
            if !CLASS_READY.swap(true, Ordering::SeqCst) {
                let hinst = GetModuleHandleW(None).unwrap_or(HMODULE(std::ptr::null_mut()));
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(tip_proc),
                    hInstance: HINSTANCE(hinst.0),
                    lpszClassName: CLASS_TIP,
                    ..Default::default()
                };
                let _ = RegisterClassExW(&wc);
            }
            let hinst = crate::ui::module_instance();
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
                CLASS_TIP,
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(hinst),
                None,
            )
            .ok()?;
            let layer = Layer::new(gfx, hwnd, scale).ok();
            Some(Self { hwnd, layer, w_px: 0, h_px: 0, x: 0, y: 0, visible: false })
        }
    }

    pub fn show(&mut self, gfx: &Gfx, text: &str, anchor_px: (i32, i32), scale: f32, dark: bool) {
        if text.is_empty() {
            self.hide();
            return;
        }
        let palette = if dark { theme::dark() } else { theme::light() };
        let spec = TextSpec::ui(12.0);
        let lines: Vec<&str> = text.split('\n').collect();
        let mut max_w = 0.0f32;
        let mut line_h = 16.0f32;
        for line in &lines {
            let (w, h) = gfx.measure(line, &spec, 10000.0);
            max_w = max_w.max(w);
            line_h = line_h.max(h);
        }
        let w_dip = max_w + 16.0;
        let h_dip = line_h * lines.len() as f32 + 8.0;
        let w_px = (w_dip * scale).ceil() as i32;
        let h_px = (h_dip * scale).ceil() as i32;
        let mut x = anchor_px.0 + (12.0 * scale) as i32;
        let mut y = anchor_px.1 + (20.0 * scale) as i32;
        if let Some(work) = capture::monitor_work_area_for_rect(capture::Rect { x: anchor_px.0, y: anchor_px.1, w: 1, h: 1 }) {
            if x + w_px > work.x + work.w {
                x = anchor_px.0 - w_px - (8.0 * scale) as i32;
            }
            if y + h_px > work.y + work.h {
                y = anchor_px.1 - h_px - (12.0 * scale) as i32;
            }
            x = x.clamp(work.x, (work.x + work.w - w_px).max(work.x));
            y = y.clamp(work.y, (work.y + work.h - h_px).max(work.y));
        }
        let text_owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
        if let Some(layer) = self.layer.as_mut() {
            let w_draw = w_px as f32 / scale;
            let h_draw = h_px as f32 / scale;
            let res = layer.paint(gfx, w_draw, h_draw, scale, x, y, |p| {
                p.fill_round_rect(UiRect::new(0.0, 0.0, w_draw, h_draw), 4.0, palette.bg_menu);
                p.stroke_round_rect(UiRect::new(0.5, 0.5, w_draw - 1.0, h_draw - 1.0), 3.5, palette.control_border, 1.0);
                for (i, line) in text_owned.iter().enumerate() {
                    p.text(
                        line,
                        UiRect::new(8.0, 4.0 + i as f32 * line_h, w_draw - 16.0, line_h),
                        spec.align(crate::gfx::Align::Center),
                        palette.text,
                    );
                }
            });
            if res.is_ok() {
                self.w_px = w_px;
                self.h_px = h_px;
                self.x = x;
                self.y = y;
                if !self.visible {
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    }
                    self.visible = true;
                }
                unsafe {
                    let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }

    pub fn destroy(&mut self) {
        self.hide();
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
        self.hwnd = HWND::default();
        self.layer = None;
    }
}

unsafe extern "system" fn tip_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
