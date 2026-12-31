// ShareX-style in-recording toolbar (ScreenRecordWindow.axaml) + region border.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::{ResetEvent, WaitForSingleObject};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TRACKMOUSEEVENT, TME_LEAVE};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture::Rect;
use crate::gfx::{Color, Gfx, HwndSurface, Paint, UiRect};
use crate::icons_gen as ic;
use crate::theme::Palette;
use crate::tip::Tooltip;
use crate::{capture, log_line, unique_output_path, Config, Recorder};

#[derive(Clone, Copy)]
pub struct EventHandles {
    pub stop: HANDLE,
    pub toggle: HANDLE,
    pub abort: HANDLE,
    pub pause: HANDLE,
}

#[derive(Clone, Copy, Debug)]
pub struct RecordOptions {
    pub show_timer: bool,
    pub show_labels: bool,
    pub ask_confirm_abort: bool,
    /// 0.0 = no start delay.
    pub start_delay_secs: f32,
    /// Some(secs) = fixed duration countdown and automatic stop.
    pub fixed_duration_secs: Option<f32>,
    pub dark: bool,
    pub debug_ui_capture: bool,
}

#[derive(Debug)]
pub enum RecOutcome {
    Saved(PathBuf),
    Aborted,
    Failed(String),
}

const WM_USER_PAINT: u32 = 0x0400;
const WM_MOUSE_LEAVE: u32 = 0x02A3;
const CLASS_BAR: PCWSTR = windows::core::w!("WinRecRecordBarV3");
const CLASS_BORDER: PCWSTR = windows::core::w!("WinRecBorderV3");
static CLASSES_READY: AtomicBool = AtomicBool::new(false);

const TIMER_WIDTH: f32 = 112.0;
const BTN_W_LABEL: f32 = 86.0;
const BTN_W_COMPACT: f32 = 40.0;
const FULL_W: f32 = 461.0;
const BAR_H: f32 = 42.0;
const GAP_PX: i32 = 3;
const BORDER_PX: i32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Start,
    Pause,
    Restart,
    Abort,
    Cancel,
    ConfirmAbort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Waiting,
    Working,
    Recording,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    None,
    StartNow,
    StopSave,
    Abort,
    PauseToggle,
    Restart,
    ConfirmAbort,
    CancelConfirm,
}

fn blend(a: Color, b: Color, t: f32) -> Color {
    Color::rgba(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        a.a + (b.a - a.a) * t,
    )
}

fn format_centis_time(secs: f32) -> String {
    let centis = (secs.max(0.0) * 100.0) as u64;
    let mins = (centis / 6000) % 60;
    let s = (centis / 100) % 60;
    let f = centis % 100;
    format!("{mins:02}:{s:02}:{f:02}")
}

pub fn run(
    cfg: Config,
    region: Rect,
    opts: RecordOptions,
    events: EventHandles,
) -> RecOutcome {
    // Make sure the output directory exists and reserve the output name for this take.
    let _ = std::fs::create_dir_all(&cfg.output_dir);
    let out_path = unique_output_path(&cfg.output_dir);
    let palette = if opts.dark { crate::theme::dark() } else { crate::theme::light() };

    let gfx = match Gfx::new() {
        Ok(g) => g,
        Err(e) => return RecOutcome::Failed(e),
    };

    let mut state = Box::new(State {
        gfx,
        hwnd: HWND::default(),
        border_hwnd: HWND::default(),
        region,
        scale: 1.0,
        bar_surface: None,
        border_surface: None,
        bar_x: 0,
        bar_y: 0,
        border_x: 0,
        border_y: 0,
        bar_w_dip: FULL_W,
        opts,
        palette,
        status: Status::Waiting,
        confirm: false,
        hover: None,
        pressed: None,
        dragging: false,
        drag_pointer: (0, 0),
        drag_origin_region: region,
        countdown: None,
        rec: None,
        rec_start: None,
        paused_at: None,
        paused_total: Duration::ZERO,
        out_path,
        cfg,
        action: Action::None,
        events,
        closing: false,
        result: RecOutcome::Aborted,
        last_timer_text: String::new(),
        last_tick_ms: 0,
        tip: None,
        tip_btn: None,
        tip_since: Instant::now(),
        tip_shown: false,
    });

    unsafe {
        if !CLASSES_READY.swap(true, Ordering::SeqCst) {
            ui_register_classes();
        }
        let hinst = crate::ui::module_instance();
        let state_ptr = (&mut *state) as *mut State;
        let hwnd = match CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS_BAR,
            windows::core::w!("ShareX - Screen recording"),
            WS_POPUP,
            0,
            100,
            100,
            100,
            None,
            None,
            Some(hinst),
            Some(state_ptr as *const core::ffi::c_void),
        ) {
            Ok(h) => h,
            Err(e) => return RecOutcome::Failed(format!("create recorder bar: {e}")),
        };
        let border_hwnd = match CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            CLASS_BORDER,
            windows::core::w!("WinRec region border"),
            WS_POPUP,
            0,
            100,
            100,
            100,
            None,
            None,
            Some(hinst),
            Some(state_ptr as *const core::ffi::c_void),
        ) {
            Ok(h) => h,
            Err(e) => {
                let _ = DestroyWindow(hwnd);
                return RecOutcome::Failed(format!("create region border: {e}"));
            }
        };
        state.hwnd = hwnd;
        state.border_hwnd = border_hwnd;
        let scale = crate::ui::scale_of(hwnd);
        state.scale = if scale > 0.25 { scale } else { 1.0 };
        state.bar_surface = HwndSurface::new(&state.gfx, hwnd, 100, 60, state.scale).ok();
        state.border_surface = HwndSurface::new(&state.gfx, border_hwnd, 100, 60, state.scale).ok();
        state.tip = Tooltip::new(&state.gfx, state.scale);
        state.layout();
        state.paint(); // also positions/shows the windows and sets their regions
        crate::ui::focus_window(hwnd);
        // Non-layered windows accept WDA_EXCLUDEFROMCAPTURE on Windows 10 (layered windows get ERROR_NOT_ENOUGH_MEMORY).
        if !state.opts.debug_ui_capture {
            crate::ui::exclude_from_capture(hwnd, true);
            crate::ui::exclude_from_capture(border_hwnd, true);
        }
        state.paint();
        if state.opts.start_delay_secs > 0.0 {
            state.countdown = Some((Instant::now(), state.opts.start_delay_secs));
            state.status = Status::Waiting;
        } else {
            state.begin_recording();
        }
        state.paint();
    }

    // Modal message + tick loop.
    let mut msg = MSG::default();
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if state.closing {
            break;
        }
        state.tick();
        if state.closing {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }

    let hwnd_final = state.hwnd;
    let border_final = state.border_hwnd;
    if let Some(t) = state.tip.as_mut() { t.destroy(); }
    let result = std::mem::replace(&mut state.result, RecOutcome::Aborted);
    // Destroy while state is still valid: window messages may still reach the wndproc.
    unsafe {
        let _ = DestroyWindow(hwnd_final);
        let _ = DestroyWindow(border_final);
    }
    drop(state);
    result
}

unsafe fn ui_register_classes() {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{RegisterClassExW, WNDCLASSEXW};
    let hinst = GetModuleHandleW(None).unwrap_or(HMODULE(std::ptr::null_mut()));
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(bar_proc),
        hInstance: HINSTANCE(hinst.0),
        lpszClassName: CLASS_BAR,
        ..Default::default()
    };
    let _ = RegisterClassExW(&wc);
    let wc2 = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(border_proc),
        hInstance: HINSTANCE(hinst.0),
        lpszClassName: CLASS_BORDER,
        ..Default::default()
    };
    let _ = RegisterClassExW(&wc2);
}

fn state_of(hwnd: HWND) -> Option<&'static mut State> {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut State;
    if p.is_null() {
        None
    } else {
        Some(unsafe { &mut *p })
    }
}

unsafe extern "system" fn border_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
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
                st.paint_border();
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn bar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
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
                st.on_mouse_move(lp);
            }
            LRESULT(0)
        }
        WM_MOUSE_LEAVE => {
            if let Some(st) = state_of(hwnd) {
                st.hover = None;
                st.tip_btn = None;
                if let Some(t) = st.tip.as_mut() {
                    t.hide();
                }
                st.paint();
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
                st.on_lbutton_up(lp);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => LRESULT(0),
        WM_RBUTTONUP => LRESULT(0),
        WM_SETCURSOR => {
            if let Some(st) = state_of(hwnd) {
                let (cx, cy) = crate::ui::cursor_pos();
                let x = (cx - st.bar_x) as f32 / st.scale;
                let y = (cy - st.bar_y) as f32 / st.scale;
                let cur = if st.dragging || (st.status == Status::Waiting && st.timer_hover(x, y)) {
                    LoadCursorW(None, IDC_SIZEALL).unwrap_or_default()
                } else {
                    LoadCursorW(None, IDC_ARROW).unwrap_or_default()
                };
                SetCursor(Some(cur));
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CLOSE => {
            if let Some(st) = state_of(hwnd) {
                if st.rec.is_some() {
                    st.action = if st.confirm { Action::ConfirmAbort } else { Action::Abort };
                } else {
                    st.finish_no_recorder(RecOutcome::Aborted);
                }
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            // State is owned by run(); only detach the pointer.
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

struct State {
    gfx: Gfx,
    hwnd: HWND,
    border_hwnd: HWND,
    region: Rect,
    scale: f32,
    bar_surface: Option<HwndSurface>,
    border_surface: Option<HwndSurface>,
    bar_x: i32,
    bar_y: i32,
    border_x: i32,
    border_y: i32,
    bar_w_dip: f32,
    opts: RecordOptions,
    palette: Palette,
    status: Status,
    confirm: bool,
    hover: Option<Btn>,
    pressed: Option<Btn>,
    dragging: bool,
    drag_pointer: (i32, i32),
    drag_origin_region: Rect,
    countdown: Option<(Instant, f32)>,
    rec: Option<Recorder>,
    rec_start: Option<Instant>,
    paused_at: Option<Instant>,
    paused_total: Duration,
    out_path: PathBuf,
    cfg: Config,
    action: Action,
    events: EventHandles,
    closing: bool,
    result: RecOutcome,
    last_timer_text: String,
    last_tick_ms: u64,
    tip: Option<Tooltip>,
    tip_btn: Option<Btn>,
    tip_since: Instant,
    tip_shown: bool,
}

impl State {
    fn bar_width(&self) -> f32 {
        if self.confirm {
            return FULL_W;
        }
        FULL_W - TIMER_WIDTH
            + if self.opts.show_timer { TIMER_WIDTH } else { 0.0 }
            - if self.opts.show_labels { 0.0 } else { (BTN_W_LABEL - BTN_W_COMPACT) * 4.0 }
    }

    fn layout(&mut self) {
        let scale = self.scale;
        let w_px = (self.bar_width() * scale).ceil() as i32;
        let h_px = (BAR_H * scale).ceil() as i32;
        let r = self.region;
        let frame_x = r.x - BORDER_PX;
        let frame_y = r.y - BORDER_PX;
        let frame_w = r.w + BORDER_PX * 2;
        let frame_h = r.h + BORDER_PX * 2;
        let content_w = frame_w.max(w_px);
        let frame_left = (content_w - frame_w) / 2;
        let toolbar_left = (content_w - w_px) / 2;
        let window_left = r.x - BORDER_PX - frame_left;

        let work = capture::monitor_work_area_for_rect(r);
        let bar_y = match work {
            Some(work) => {
                let frame_top = frame_y;
                let frame_bottom = frame_y + frame_h;
                let fits_below = frame_bottom + GAP_PX + h_px <= work.y + work.h;
                let fits_above = frame_top - GAP_PX - h_px >= work.y;
                if fits_below {
                    frame_bottom + GAP_PX
                } else if fits_above {
                    frame_top - GAP_PX - h_px
                } else {
                    // Region fills the work area (e.g. Space-selected full desktop): keep the bar
                    // inside the screen instead of pushing it off the bottom edge.
                    (work.y + work.h - h_px - 8).max(work.y)
                }
            }
            None => frame_y + frame_h + GAP_PX,
        };
        self.bar_x = window_left + toolbar_left;
        self.bar_y = bar_y;
        self.border_x = frame_x;
        self.border_y = frame_y;
        self.bar_w_dip = self.bar_width();
    }

    fn button_layout(&self) -> Vec<(Btn, UiRect)> {
        let inner_h = BAR_H - 2.0;
        let bw = if self.opts.show_labels { BTN_W_LABEL } else { BTN_W_COMPACT };
        let mut out = Vec::with_capacity(6);
        if self.confirm {
            let w = self.bar_width();
            let inner_right = w - 1.0;
            let confirm = UiRect::new(inner_right - bw, 1.0, bw, inner_h);
            let cancel = UiRect::new(confirm.x - 1.0 - bw, 1.0, bw, inner_h);
            out.push((Btn::Cancel, cancel));
            out.push((Btn::ConfirmAbort, confirm));
            return out;
        }
        let mut x = 1.0 + if self.opts.show_timer { TIMER_WIDTH } else { 0.0 };
        for b in [Btn::Start, Btn::Pause, Btn::Restart, Btn::Abort] {
            out.push((b, UiRect::new(x, 1.0, bw, inner_h)));
            x += bw + 1.0;
        }
        out
    }

    fn hit_button(&self, x: f32, y: f32) -> Option<Btn> {
        for (b, r) in self.button_layout() {
            if r.contains(x, y) && self.button_enabled(b) {
                return Some(b);
            }
        }
        None
    }

    fn timer_hover(&self, x: f32, y: f32) -> bool {
        self.opts.show_timer
            && !self.confirm
            && UiRect::new(1.0, 1.0, TIMER_WIDTH, BAR_H - 2.0).contains(x, y)
    }

    fn button_enabled(&self, b: Btn) -> bool {
        match b {
            Btn::Cancel | Btn::ConfirmAbort => true,
            Btn::Abort => true,
            Btn::Start => true,
            Btn::Pause => !matches!(self.status, Status::Working),
            Btn::Restart => matches!(self.status, Status::Recording | Status::Paused),
        }
    }

    fn accent(&self) -> Color {
        match self.status {
            Status::Recording => Color::hex(0xFF0000),
            _ => Color::hex(0xDAA520),
        }
    }

    fn text_color(&self) -> Color {
        self.palette.text
    }

    fn effective_elapsed(&self) -> Duration {
        let Some(start) = self.rec_start else {
            return Duration::ZERO;
        };
        let now = self.paused_at.unwrap_or_else(Instant::now);
        now.saturating_duration_since(start).saturating_sub(self.paused_total)
    }

    fn timer_text(&self) -> String {
        match self.status {
            Status::Waiting => {
                if let Some((started, total)) = self.countdown {
                    let rem = (total - started.elapsed().as_secs_f32()).max(0.0);
                    format_centis_time(rem)
                } else {
                    "00:00:00".to_string()
                }
            }
            Status::Working => "00:00:00".to_string(),
            Status::Recording | Status::Paused => {
                let elapsed = self.effective_elapsed().as_secs_f32();
                match self.opts.fixed_duration_secs {
                    Some(d) => format_centis_time((d - elapsed).max(0.0)),
                    None => format_centis_time(elapsed),
                }
            }
        }
    }

    fn on_mouse_move(&mut self, lp: LPARAM) {
        unsafe {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
        }
        let (cx, cy) = crate::ui::cursor_pos();
        if self.dragging && (self.pressed.is_none()) {
            // Dragging the timer segment moves the bar and the recording region (only while waiting).
            let dx = cx - self.drag_pointer.0;
            let dy = cy - self.drag_pointer.1;
            let vs = capture::virtual_screen_rect();
            let cand = Rect {
                x: self.drag_origin_region.x + dx,
                y: self.drag_origin_region.y + dy,
                w: self.drag_origin_region.w,
                h: self.drag_origin_region.h,
            };
            if cand.x >= vs.x && cand.y >= vs.y && cand.x + cand.w <= vs.x + vs.w && cand.y + cand.h <= vs.y + vs.h {
                self.region = cand;
                self.layout();
                self.paint();
            }
            return;
        }
        let x = (cx - self.bar_x) as f32 / self.scale;
        let y = (cy - self.bar_y) as f32 / self.scale;
        let hover = self.hit_button(x, y);
        if hover != self.hover {
            self.hover = hover;
            if let Some(t) = self.tip.as_mut() {
                t.hide();
            }
            self.tip_btn = hover;
            self.tip_since = Instant::now();
            self.tip_shown = false;
            self.paint();
        }
    }

    fn on_lbutton_down(&mut self, lp: LPARAM) {
        if let Some(t) = self.tip.as_mut() {
            t.hide();
        }
        self.tip_shown = true;
        let x = crate::ui::loword(lp) as f32 / self.scale;
        let y = crate::ui::hiword(lp) as f32 / self.scale;
        if let Some(b) = self.hit_button(x, y) {
            self.pressed = Some(b);
            unsafe {
                SetCapture(self.hwnd);
            }
            self.paint();
            return;
        }
        if self.status == Status::Waiting && self.timer_hover(x, y) {
            let (cx, cy) = crate::ui::cursor_pos();
            self.dragging = true;
            self.drag_pointer = (cx, cy);
            self.drag_origin_region = self.region;
            unsafe {
                SetCapture(self.hwnd);
            }
        }
    }

    fn on_lbutton_up(&mut self, lp: LPARAM) {
        unsafe {
            let _ = ReleaseCapture();
        }
        if self.dragging {
            self.dragging = false;
            self.paint();
            return;
        }
        let x = crate::ui::loword(lp) as f32 / self.scale;
        let y = crate::ui::hiword(lp) as f32 / self.scale;
        let down = self.pressed.take();
        let up = self.hit_button(x, y);
        if down.is_some() && down == up {
            if let Some(btn) = up {
                self.action = match btn {
                    Btn::Start | Btn::Pause => match self.status {
                        Status::Waiting => Action::StartNow,
                        Status::Recording => Action::StopSave,
                        Status::Paused => Action::StopSave,
                        Status::Working => Action::Abort,
                    },
                    Btn::Restart => Action::Restart,
                    Btn::Abort => {
                        if self.opts.ask_confirm_abort {
                            Action::Abort // handled with confirmation below
                        } else {
                            Action::Abort
                        }
                    }
                    Btn::Cancel => Action::CancelConfirm,
                    Btn::ConfirmAbort => Action::ConfirmAbort,
                };
                if btn == Btn::Abort && self.opts.ask_confirm_abort && !self.confirm {
                    // Show inline confirmation instead of aborting immediately.
                    self.action = Action::None;
                    self.confirm = true;
                    self.layout();
                } else if btn == Btn::Pause && self.status == Status::Recording {
                    self.action = Action::PauseToggle;
                } else if btn == Btn::Pause && self.status == Status::Paused {
                    self.action = Action::PauseToggle;
                } else if btn == Btn::Pause && self.status == Status::Waiting {
                    self.action = Action::StartNow;
                }
            }
        }
        self.paint();
    }

    fn tick(&mut self) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        // External IPC events (checked every tick so actions are responsive).
        unsafe {
            if WaitForSingleObject(self.events.abort, 0) == WAIT_OBJECT_0 {
                let _ = ResetEvent(self.events.abort);
                // External abort (hotkey / CLI) discards immediately, without the inline confirmation.
                if self.rec.is_some() {
                    self.do_abort();
                } else {
                    self.finish_no_recorder(RecOutcome::Aborted);
                }
                return;
            } else if WaitForSingleObject(self.events.stop, 0) == WAIT_OBJECT_0 {
                let _ = ResetEvent(self.events.stop);
                self.action = Action::StopSave;
            } else if WaitForSingleObject(self.events.toggle, 0) == WAIT_OBJECT_0 {
                let _ = ResetEvent(self.events.toggle);
                self.action = match self.status {
                    Status::Waiting => Action::StartNow,
                    Status::Recording | Status::Paused => Action::StopSave,
                    Status::Working => Action::Abort,
                };
            } else if WaitForSingleObject(self.events.pause, 0) == WAIT_OBJECT_0 {
                let _ = ResetEvent(self.events.pause);
                match self.status {
                    Status::Recording | Status::Paused => self.action = Action::PauseToggle,
                    Status::Waiting => self.action = Action::StartNow,
                    Status::Working => {}
                }
            }
        }
        match self.action {
            Action::None => {}
            Action::StartNow => {
                self.action = Action::None;
                if self.status == Status::Waiting {
                    self.countdown = None;
                    self.begin_recording();
                }
            }
            Action::StopSave => {
                self.action = Action::None;
                self.do_stop();
                return;
            }
            Action::Abort => {
                self.action = Action::None;
                if self.opts.ask_confirm_abort && !self.confirm {
                    self.confirm = true;
                    self.layout();
                    self.paint();
                } else {
                    self.do_abort();
                }
                return;
            }
            Action::ConfirmAbort => {
                self.action = Action::None;
                self.do_abort();
                return;
            }
            Action::CancelConfirm => {
                self.action = Action::None;
                self.confirm = false;
                self.layout();
                self.paint();
            }
            Action::PauseToggle => {
                self.action = Action::None;
                self.toggle_pause();
            }
            Action::Restart => {
                self.action = Action::None;
                self.do_restart();
            }
        }

        // Countdown → begin recording.
        if self.status == Status::Waiting {
            if let Some((started, total)) = self.countdown {
                if started.elapsed().as_secs_f32() >= total {
                    self.countdown = None;
                    self.begin_recording();
                }
            }
        }

        // Working → Recording once the worker has initialized capture and started its clock.
        if self.status == Status::Working {
            let started = self
                .rec
                .as_ref()
                .and_then(|r| r.started_at.lock().ok().and_then(|g| *g));
            if started.is_some() {
                self.status = Status::Recording;
                self.rec_start = Some(Instant::now());
                self.paused_total = Duration::ZERO;
                self.paused_at = None;
                self.paint();
            }
        }

        // Worker exited unexpectedly (capture/writer failure).
        if matches!(self.status, Status::Working | Status::Recording | Status::Paused)
            && self.rec.as_ref().map(|r| r.is_finished()).unwrap_or(false)
        {
            if let Some(rec) = self.rec.take() {
                let err = rec.finish(false).err().map(|e| e.to_string());
                let msg = err.unwrap_or_else(|| "recorder stopped unexpectedly".to_string());
                log_line(format!("record: {msg}"));
                self.finish_no_recorder(RecOutcome::Failed(msg));
            }
            return;
        }

        // Fixed duration reached.
        if self.status == Status::Recording {
            if let Some(d) = self.opts.fixed_duration_secs {
                if self.effective_elapsed().as_secs_f32() >= d {
                    self.do_stop();
                    return;
                }
            }
        }

        // Tooltips for compact (icon-only) buttons, shown after a short hover dwell.
        if self.tip_shown == false && self.status == Status::Waiting && !self.opts.show_labels && !self.confirm && self.pressed.is_none() {
            if let Some(b) = self.tip_btn {
                if self.hover == Some(b) && self.tip_since.elapsed() >= Duration::from_millis(450) {
                    let text = match b {
                        Btn::Start => match self.status { Status::Waiting => "Start", _ => "Stop" },
                        Btn::Pause => match self.status { Status::Recording => "Pause", _ => "Resume" },
                        Btn::Restart => "Restart",
                        Btn::Abort => "Abort",
                        _ => "",
                    };
                    if !text.is_empty() {
                        if let Some(t) = self.tip.as_mut() {
                            let (cx, cy) = crate::ui::cursor_pos();
                            t.show(&self.gfx, text, (cx, cy), self.scale, self.opts.dark);
                            self.tip_shown = true;
                        }
                    }
                }
            }
        }
        // Repaint the timer at ShareX's 50ms DispatcherTimer cadence.
        if now_ms.saturating_sub(self.last_tick_ms) >= 45 {
            self.last_tick_ms = now_ms;
            let text = self.timer_text();
            if text != self.last_timer_text {
                self.last_timer_text = text;
                self.paint();
            }
        }
        if self.dragging {
            self.on_mouse_move(LPARAM(0));
        }
    }

    fn begin_recording(&mut self) {
        if self.rec.is_some() {
            return;
        }
        // Layered tooltip windows cannot be excluded from capture on Windows 10, so hide tooltips
        // as soon as recording (WGC capture) begins to keep them out of the MP4.
        if let Some(t) = self.tip.as_mut() {
            t.hide();
        }
        self.tip_shown = true;
        self.confirm = false;
        self.status = Status::Working;
        self.rec_start = None;
        self.paused_at = None;
        self.paused_total = Duration::ZERO;
        self.layout();
        let mut cfg = self.cfg.clone();
        cfg.fps = self.cfg.fps;
        // Reserve output again (previous discarded take may have removed the file; name stays free).
        let _ = std::fs::create_dir_all(&cfg.output_dir);
        match Recorder::spawn(&cfg, self.region, self.out_path.clone(), None) {
            Ok(rec) => self.rec = Some(rec),
            Err(e) => {
                log_line(format!("record: spawn failed: {e}"));
                self.finish_no_recorder(RecOutcome::Failed(e.to_string()));
                return;
            }
        }
        self.paint();
    }

    fn toggle_pause(&mut self) {
        match self.status {
            Status::Recording => {
                if let Some(rec) = &self.rec {
                    rec.set_paused(true);
                }
                self.paused_at = Some(Instant::now());
                self.status = Status::Paused;
                self.paint();
            }
            Status::Paused => {
                if let Some(rec) = &self.rec {
                    rec.set_paused(false);
                }
                if let Some(p) = self.paused_at.take() {
                    self.paused_total += p.elapsed();
                }
                self.status = Status::Recording;
                self.paint();
            }
            _ => {}
        }
    }

    fn do_restart(&mut self) {
        // Discard the current take and start over, optionally counting down again.
        if let Some(rec) = self.rec.take() {
            let _ = rec.finish(true);
        }
        self.rec_start = None;
        self.paused_at = None;
        self.paused_total = Duration::ZERO;
        self.confirm = false;
        self.status = Status::Waiting;
        self.tip_shown = false;
        if self.opts.start_delay_secs > 0.0 {
            self.countdown = Some((Instant::now(), self.opts.start_delay_secs));
            self.layout();
            self.paint();
        } else {
            self.countdown = None;
            self.begin_recording();
        }
    }

    fn do_stop(&mut self) {
        // ShareX hides the recorder window once encoding starts.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            if !self.border_hwnd.0.is_null() {
                let _ = ShowWindow(self.border_hwnd, SW_HIDE);
            }
        }
        self.closing = true;
        if let Some(rec) = self.rec.take() {
            match rec.finish(false) {
                Ok(()) => self.result = RecOutcome::Saved(self.out_path.clone()),
                Err(e) => self.result = RecOutcome::Failed(e.to_string()),
            }
        } else {
            // Nothing was recorded yet.
            let _ = std::fs::remove_file(&self.out_path);
            self.result = RecOutcome::Aborted;
        }
    }

    fn do_abort(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            if !self.border_hwnd.0.is_null() {
                let _ = ShowWindow(self.border_hwnd, SW_HIDE);
            }
        }
        self.closing = true;
        if let Some(rec) = self.rec.take() {
            let _ = rec.finish(true);
        } else {
            let _ = std::fs::remove_file(&self.out_path);
        }
        self.result = RecOutcome::Aborted;
    }

    fn finish_no_recorder(&mut self, outcome: RecOutcome) {
        self.closing = true;
        self.result = outcome;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            if !self.border_hwnd.0.is_null() {
                let _ = ShowWindow(self.border_hwnd, SW_HIDE);
            }
        }
    }

    fn paint(&mut self) {
        let scale = self.scale;
        let palette = self.palette;
        let accent = self.accent();
        let palette_clone = palette;
        let opts = self.opts;
        let status = self.status;
        let confirm = self.confirm;
        let hover = self.hover;
        let pressed = self.pressed;
        let timer_text = self.timer_text();
        let buttons = self.button_layout();
        let bar_w_dip = self.bar_width();
        let w_px = (bar_w_dip * scale).ceil() as i32;
        let h_px = (BAR_H * scale).ceil() as i32;
        let w_draw_dip = w_px as f32 / scale;
        let h_draw_dip = h_px as f32 / scale;

        let enabled_start = true;
        let enabled_pause = !matches!(status, Status::Working);
        let enabled_restart = matches!(status, Status::Recording | Status::Paused);

        // State-dependent labels/icons.
        let mut btn_models: Vec<(Btn, UiRect, String, &'static crate::gfx::IconDef, bool, Color, Color, bool)> = Vec::new();
        for (b, r) in &buttons {
            let enabled = match b {
                Btn::Start | Btn::Cancel | Btn::ConfirmAbort | Btn::Abort => enabled_start,
                Btn::Pause => enabled_pause,
                Btn::Restart => enabled_restart,
            };
            let (label, icon, special_bg) = match b {
                Btn::Start => {
                    let (l, i) = match status {
                        Status::Recording | Status::Paused | Status::Working => ("Stop", &ic::STOP),
                        Status::Waiting => ("Start", &ic::CIRCLE_PLAY),
                    };
                    (l.to_string(), i, false)
                }
                Btn::Pause => match status {
                    Status::Recording => ("Pause".to_string(), &ic::PAUSE, false),
                    _ => ("Resume".to_string(), &ic::PLAY, false),
                },
                Btn::Restart => ("Restart".to_string(), &ic::RESET, false),
                Btn::Abort => ("Abort".to_string(), &ic::CLOSE, false),
                Btn::Cancel => ("Cancel".to_string(), &ic::CLOSE, false),
                Btn::ConfirmAbort => ("Abort".to_string(), &ic::CLOSE, false),
            };
            let is_hover = hover == Some(*b) && enabled;
            let is_pressed = pressed == Some(*b) && enabled;
            let bg = if !enabled {
                blend(palette.bg_toolbar, palette.control_bg, 0.35)
            } else if is_hover && !is_pressed {
                palette.control_hover
            } else {
                palette.control_bg
            };
            let fg = if enabled { palette.text } else { palette.text.fade(0.35) };
            let icon_col = if enabled { palette.accent_icon } else { palette.accent_icon.fade(0.35) };
            btn_models.push((*b, *r, label, icon, enabled, bg, fg, special_bg));
            let _ = icon_col;
        }

        self.sync_geometry();
        let gfx = &self.gfx;
        if let Some(surf) = self.bar_surface.as_ref() {
            surf.paint(gfx, palette.bg_toolbar, |p| {
                // Card background + 1px border, corner radius 8 (corners are clipped by the window region).
                p.fill_round_rect(UiRect::new(0.0, 0.0, w_draw_dip, h_draw_dip), 8.0, palette.bg_toolbar);
                p.stroke_round_rect(
                    UiRect::new(0.5, 0.5, w_draw_dip - 1.0, h_draw_dip - 1.0),
                    7.5,
                    palette.border,
                    1.0,
                );
                p.push_clip(UiRect::new(1.0, 1.0, w_draw_dip - 2.0, h_draw_dip - 2.0));
                if confirm {
                    // AbortConfirmation grid: text + Cancel + Abort, full toolbar width.
                    let inner_h = BAR_H - 2.0;
                    p.text(
                        "Abort this recording?",
                        UiRect::new(11.0, 1.0, bar_w_dip - 190.0, inner_h),
                        crate::gfx::TextSpec::semi(13.0),
                        palette.text,
                    );
                    for (b, r, label, _icon, enabled, bg, fg, _) in &btn_models {
                        paint_button(p, *r, *bg, palette, *b, *enabled, *fg, default_bg_for(*b, palette), label, None, false, *b, &opts);
                        let _ = (b, r, label);
                    }
                } else {
                    // Timer segment.
                    let mut timer_x0 = 1.0;
                    if opts.show_timer {
                        let seg = UiRect::new(1.0, 1.0, TIMER_WIDTH, BAR_H - 2.0);
                        fill_round_left(p, seg, 7.0, palette.bg_panel);
                        // Status dot (8x8, radius 4) + 9px gap + timer text (14px mono).
                        let tspec = crate::gfx::TextSpec::mono(14.0);
                        let tw = p.text_width(&timer_text, tspec);
                        let total = 8.0 + 9.0 + tw;
                        let sx = seg.x + (seg.w - total) / 2.0;
                        let cy = BAR_H / 2.0;
                        p.fill_ellipse(sx + 4.0, cy, 4.0, 4.0, accent);
                        p.text(&timer_text, UiRect::new(sx + 8.0 + 9.0, 1.0, tw + 4.0, BAR_H - 2.0), tspec, palette.text);
                        timer_x0 = 1.0 + TIMER_WIDTH;
                    }
                    let _ = timer_x0;
                    for (b, r, label, icon, enabled, bg, fg, _) in &btn_models {
                        let cutout = Some(palette.control_bg);
                        let _ = cutout;
                        paint_button(
                            p,
                            *r,
                            *bg,
                            palette,
                            *b,
                            *enabled,
                            *fg,
                            default_bg_for(*b, palette),
                            label,
                            Some(icon),
                            opts.show_labels,
                            *b,
                            &opts,
                        );
                    }
                }
                p.pop_clip();
            });
        }
        self.paint_border();
    }

    /// Repositions/resizes the non-layered bar and border windows, sets their regions and resizes
    /// the D2D HWND surfaces. The bar uses a rounded window region (radius 8 DIP); the border window
    /// region is a 1-pixel ring around the capture region.
    fn sync_geometry(&mut self) {
        let scale = self.scale;
        let w_px = (self.bar_width() * scale).ceil() as i32;
        let h_px = (BAR_H * scale).ceil() as i32;
        let rw = self.region.w + BORDER_PX * 2;
        let rh = self.region.h + BORDER_PX * 2;
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                self.bar_x,
                self.bar_y,
                w_px,
                h_px,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let rad = ((16.0 * scale).round() as i32).max(2);
            let rgn = CreateRoundRectRgn(0, 0, w_px + 1, h_px + 1, rad, rad);
            if !rgn.0.is_null() {
                let _ = SetWindowRgn(self.hwnd, Some(rgn), true);
            }
            let _ = SetWindowPos(
                self.border_hwnd,
                Some(HWND_TOPMOST),
                self.region.x - BORDER_PX,
                self.region.y - BORDER_PX,
                rw,
                rh,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if rw > 2 && rh > 2 {
                let outer = CreateRectRgn(0, 0, rw, rh);
                let inner = CreateRectRgn(BORDER_PX, BORDER_PX, rw - BORDER_PX, rh - BORDER_PX);
                let ring = CreateRectRgn(0, 0, 0, 0);
                let _ = CombineRgn(Some(ring), Some(outer), Some(inner), RGN_DIFF);
                let _ = DeleteObject(HGDIOBJ(outer.0));
                let _ = DeleteObject(HGDIOBJ(inner.0));
                if !ring.0.is_null() {
                    let _ = SetWindowRgn(self.border_hwnd, Some(ring), true);
                }
            }
        }
        if let Some(s) = self.bar_surface.as_mut() {
            s.ensure(&self.gfx, w_px, h_px, scale);
        }
        if let Some(s) = self.border_surface.as_mut() {
            s.ensure(&self.gfx, rw, rh, scale);
        }
    }

    /// 1-pixel ring outside the capture rect: accent color with dark dashes (5 on / 5 off DIP).
    fn paint_border(&mut self) {
        let scale = self.scale;
        let accent = self.accent();
        let gfx = &self.gfx;
        if let Some(surf) = self.border_surface.as_ref() {
            let bw_dip = (self.region.w + BORDER_PX * 2) as f32 / scale;
            let bh_dip = (self.region.h + BORDER_PX * 2) as f32 / scale;
            surf.paint(gfx, accent, |p| {
                let r = UiRect::new(0.5, 0.5, (bw_dip - 1.0).max(1.0), (bh_dip - 1.0).max(1.0));
                // The ring is filled with the accent; dark dashes leave accent-colored gaps.
                p.dashed_rect(r, Color::argb(0xDC141414), 1.0, &[5.0, 5.0], 0.0);
            });
        }
    }
}

fn default_bg_for(b: Btn, palette: Palette) -> Color {
    match b {
        Btn::Start => palette.control_bg,
        _ => palette.control_bg,
    }
}

fn fill_round_left(p: &Paint, r: UiRect, radius: f32, c: Color) {
    p.fill_round_rect(r, radius, c);
    p.fill_rect(UiRect::new(r.x + radius, r.y, (r.w - radius).max(0.0), r.h), c);
}

fn fill_round_right(p: &Paint, r: UiRect, radius: f32, c: Color) {
    p.fill_round_rect(r, radius, c);
    p.fill_rect(UiRect::new(r.x, r.y, (r.w - radius).max(0.0), r.h), c);
}

#[allow(clippy::too_many_arguments)]
fn paint_button(
    p: &Paint,
    r: UiRect,
    bg: Color,
    palette: Palette,
    _btn: Btn,
    enabled: bool,
    fg: Color,
    _default_bg: Color,
    label: &str,
    icon: Option<&'static crate::gfx::IconDef>,
    show_labels: bool,
    b: Btn,
    opts: &RecordOptions,
) {
    let radius = 7.0;
    match b {
        Btn::Start => fill_round_left(p, r, radius, bg),
        Btn::Abort | Btn::ConfirmAbort => fill_round_right(p, r, radius, bg),
        _ => p.fill_rect(r, bg),
    }
    if show_labels && icon.is_some() {
        let tspec = crate::gfx::TextSpec::ui(13.0);
        let tw = p.text_width(label, tspec);
        let total = 15.0 + 7.0 + tw;
        let sx = r.x + (r.w - total) / 2.0;
        let cy = r.y + r.h / 2.0;
        let icon_col = if enabled { palette.accent_icon } else { palette.accent_icon.fade(0.35) };
        p.icon(icon.unwrap(), sx, cy - 7.5, 15.0, icon_col, Some(bg));
        p.text(label, UiRect::new(sx + 15.0 + 7.0, r.y, tw + 4.0, r.h), tspec, fg);
    } else if let Some(icon) = icon {
        let icon_col = if enabled { palette.accent_icon } else { palette.accent_icon.fade(0.35) };
        let sx = r.x + (r.w - 15.0) / 2.0;
        let cy = r.y + r.h / 2.0;
        p.icon(icon, sx, cy - 7.5, 15.0, icon_col, Some(bg));
    } else {
        let tspec = crate::gfx::TextSpec::ui(13.0).align(crate::gfx::Align::Center);
        p.text(label, UiRect::new(r.x, r.y, r.w, r.h), tspec, fg);
    }
    let _ = opts;
}
