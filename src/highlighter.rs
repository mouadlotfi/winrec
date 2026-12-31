// Mouse highlighter overlay used during recording (ShareX Tools mouse highlighter, recording session).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture::Rect;
use crate::gfx::{Color, Gfx, Layer, Paint};
use crate::{log_line, Config};

const WM_HL_STOP: u32 = WM_APP + 30;

pub struct Highlighter {
    stop: Arc<AtomicBool>,
    hwnd: isize,
    handle: Option<JoinHandle<()>>,
}

impl Highlighter {
    pub fn start(cfg: &Config, region: Rect) -> Option<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let cfg = cfg.clone();
        let (tx, rx) = std::sync::mpsc::channel::<isize>();
        let handle = thread::Builder::new().name("highlighter".into()).spawn(move || {
            let hwnd = hl_worker(cfg, region, stop2, tx);
            unsafe {
                if !hwnd.0.is_null() {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }).ok()?;
        let hwnd = rx.recv_timeout(Duration::from_secs(2)).unwrap_or(0);
        Some(Self { stop, hwnd, handle: Some(handle) })
    }
}

impl Drop for Highlighter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if self.hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as *mut core::ffi::c_void)), WM_HL_STOP, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

unsafe extern "system" fn hl_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[derive(Clone, Copy)]
struct BtnState {
    down: bool,
    press_time: Option<Instant>,
    release_time: Option<Instant>,
    x: f32,
    y: f32,
}

struct Click {
    btn: usize,
    x: f32, // image physical px relative to region
    y: f32,
    start: Instant,
    released: bool,
}

fn hl_worker(cfg: Config, region: Rect, stop: Arc<AtomicBool>, tx: std::sync::mpsc::Sender<isize>) -> HWND {
    unsafe {
        let class = w!("WinRecHighlighterV1");
        let hinst = GetModuleHandleW(None).unwrap_or(HMODULE(std::ptr::null_mut()));
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hl_proc),
            hInstance: HINSTANCE(hinst.0),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("WinRec highlighter"),
            WS_POPUP,
            region.x,
            region.y,
            region.w,
            region.h,
            None,
            None,
            Some(HINSTANCE(hinst.0)),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log_line(format!("highlighter: window failed: {e}"));
                let _ = tx.send(0);
                return HWND::default();
            }
        };
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = tx.send(hwnd.0 as isize);
        let scale = crate::ui::scale_of(hwnd).max(0.5);
        let gfx = match Gfx::new() {
            Ok(g) => g,
            Err(e) => {
                log_line(format!("highlighter: D2D failed: {e}"));
                return hwnd;
            }
        };
        let mut layer = match Layer::new(&gfx, hwnd, scale) {
            Ok(l) => l,
            Err(e) => {
                log_line(format!("highlighter: layer failed: {e}"));
                return hwnd;
            }
        };
        let w_px = region.w.max(1);
        let h_px = region.h.max(1);
        let w_dip = w_px as f32 / scale;
        let h_dip = h_px as f32 / scale;
        let mut msg = MSG::default();
        let mut clicks: Vec<Click> = Vec::new();
        let buttons: [(usize, u16); 3] = [(0, VK_LBUTTON.0), (1, VK_RBUTTON.0), (2, VK_MBUTTON.0)];
        let mut states = [BtnState { down: false, press_time: None, release_time: None, x: 0.0, y: 0.0 }; 3];
        let mut last_painted_visible = true;
        while !stop.load(Ordering::Relaxed) {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_HL_STOP {
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let (cx, cy) = crate::ui::cursor_pos();
            let ix = (cx - region.x) as f32;
            let iy = (cy - region.y) as f32;
            let now = Instant::now();
            for (i, (_, vk)) in buttons.iter().enumerate() {
                let down = (unsafe { GetAsyncKeyState(*vk as i32) } as u16 & 0x8000) != 0;
                let st = &mut states[i];
                let was = st.down;
                st.down = down;
                st.x = ix;
                st.y = iy;
                if down && !was {
                    st.press_time = Some(now);
                    st.release_time = None;
                    let enabled = match i {
                        0 => cfg.hl_primary,
                        1 => cfg.hl_secondary,
                        _ => cfg.hl_middle,
                    };
                    if enabled && ix >= 0.0 && iy >= 0.0 && ix < region.w as f32 && iy < region.h as f32 {
                        clicks.push(Click { btn: i, x: ix, y: iy, start: now, released: false });
                    }
                } else if !down && was {
                    st.release_time = Some(now);
                    for c in clicks.iter_mut().rev() {
                        if c.btn == i && !c.released {
                            c.released = true;
                            break;
                        }
                    }
                }
                if cfg.hl_follow_cursor && down {
                    if let Some(c) = clicks.iter_mut().rev().find(|c| c.btn == i && !c.released) {
                        c.x = ix;
                        c.y = iy;
                    }
                }
            }
            // Expire old clicks.
            clicks.retain(|c| {
                let elapsed = c.start.elapsed().as_millis() as u32;
                if cfg.hl_mode == 0 {
                    elapsed < cfg.hl_fade_delay + cfg.hl_fade_duration.max(1)
                } else {
                    elapsed < cfg.hl_ripple_duration
                }
            });
            let always_visible = cfg.hl_mode == 0 && (cfg.hl_always_color >> 24) > 0 && ix >= 0.0 && iy >= 0.0 && ix < region.w as f32 && iy < region.h as f32;
            let any = always_visible || !clicks.is_empty();
            if !any && !last_painted_visible {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            let clicks_snap: Vec<(usize, f32, f32, f32, bool)> = clicks.iter().map(|c| (c.btn, c.x, c.y, c.start.elapsed().as_secs_f32(), c.released)).collect();
            // paint_highlights converts physical pixels to DIPs (ix/scale) itself.
            let cursor_dip = (ix, iy);
            let res = layer.paint(&gfx, w_dip, h_dip, scale, region.x, region.y, |p| {
                paint_highlights(p, &cfg, scale, w_dip, h_dip, cursor_dip, &clicks_snap);
            });
            if res.is_err() {
                log_line("highlighter: paint failed");
            }
            last_painted_visible = any;
            thread::sleep(Duration::from_millis(16));
        }
        hwnd
    }
}

fn paint_highlights(p: &Paint, cfg: &Config, scale: f32, w: f32, h: f32, cursor: (f32, f32), clicks: &[(usize, f32, f32, f32, bool)]) {
    let _ = (w, h);
    let radius = cfg.hl_radius as f32;
    if cfg.hl_mode == 0 {
        // Persistent always-highlight.
        let c = Color::argb(cfg.hl_always_color);
        if c.a > 0.0 {
            let x = cursor.0 / scale;
            let y = cursor.1 / scale;
            p.fill_ellipse(x, y, radius, radius, Color::rgba(c.r, c.g, c.b, c.a * 0.55));
            p.stroke_ellipse(x, y, radius, radius, Color::rgba(c.r, c.g, c.b, c.a), 2.0);
        }
        for (btn, bx, by, elapsed_ms, _rel) in clicks {
            let col = Color::argb(match btn { 0 => cfg.hl_primary_color, 1 => cfg.hl_secondary_color, _ => cfg.hl_middle_color });
            let elapsed = *elapsed_ms * 1000.0;
            let delay = cfg.hl_fade_delay as f32;
            let dur = cfg.hl_fade_duration.max(1) as f32;
            let k = if elapsed <= delay { 1.0 } else { (1.0 - (elapsed - delay) / dur).clamp(0.0, 1.0) };
            if k <= 0.0 {
                continue;
            }
            let x = *bx / scale;
            let y = *by / scale;
            let a = col.a * k;
            p.fill_ellipse(x, y, radius, radius, Color::rgba(col.r, col.g, col.b, a * 0.45));
            p.stroke_ellipse(x, y, radius, radius, Color::rgba(col.r, col.g, col.b, a), 2.0);
        }
    } else {
        // Ripple mode.
        for (btn, bx, by, elapsed_ms, rel) in clicks {
            let col = Color::argb(match btn { 0 => cfg.hl_primary_color, 1 => cfg.hl_secondary_color, _ => cfg.hl_middle_color });
            let dur = cfg.hl_ripple_duration.max(1) as f32;
            let progress = (*elapsed_ms * 1000.0 / dur).clamp(0.0, 1.0);
            let r = cfg.hl_ripple_size as f32 * (0.25 + 0.75 * progress);
            let alpha = (1.0 - progress) * cfg.hl_ripple_intensity.clamp(0.0, 1.35) * col.a;
            let x = *bx / scale;
            let y = *by / scale;
            let c = Color::rgba(col.r, col.g, col.b, alpha.clamp(0.0, 1.0));
            p.stroke_ellipse(x, y, r, r, c, 2.5);
            let cross = match btn { 0 => cfg.hl_primary_cross, 1 => cfg.hl_secondary_cross, _ => cfg.hl_middle_cross };
            if cross {
                let _ = rel;
                let a = alpha.clamp(0.0, 1.0);
                let l = 14.0f32.max(r * 0.6) * (1.0 - progress * 0.5);
                let cc = Color::rgba(col.r, col.g, col.b, a);
                p.line(x - l, y, x + l, y, cc, 2.0);
                p.line(x, y - l, x, y + l, cc, 2.0);
            }
        }
    }
}
