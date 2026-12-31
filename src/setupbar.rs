// ShareX-style pre-recording configuration bar (ScreenRecorderBarWindow).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::{ResetEvent, WaitForSingleObject};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture::{self, Rect};
use crate::devices::{self, DeviceLists};
use crate::gfx::{Align, Color, Font, Gfx, IconDef, Layer, Paint, TextSpec, UiRect, VAlign};
use crate::icons_gen as ic;
use crate::popup::{self, MenuStyle};
use crate::recordbar::EventHandles;
use crate::theme::{self, Palette};
use crate::tip::Tooltip;
use crate::{log_line, Config};

const CLASS_SETUP: windows::core::PCWSTR = w!("WinRecSetupBarV3");
const CLASS_SETUP_BORDER: windows::core::PCWSTR = w!("WinRecSetupBorderV3");
const WM_MOUSE_LEAVE: u32 = 0x02A3;
static CLASSES_READY: AtomicBool = AtomicBool::new(false);
const GOLD: Color = Color::hex(0xDAA520);
const BTN_H: f32 = 36.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToggleId {
    Delay,
    SystemAudio,
    Mic,
    Camera,
    Cursor,
    Highlighter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SliderId {
    SystemGain,
    MicGain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComboId {
    SysDevice,
    MicDevice,
    CamDevice,
    CamShape,
    CamPos,
    CamRes,
    HlMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NumField {
    Fps,
    Bitrate,
    Duration,
    CamWidth,
    CamMargin,
    CamFps,
    HlRadius,
    HlFadeDelay,
    HlFadeDuration,
    HlRippleSize,
    HlRippleIntensity,
    HlRippleDuration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckId {
    FixedDuration,
    ShowBefore,
    ShowTimer,
    ShowLabels,
    HlPrimary,
    HlSecondary,
    HlMiddle,
    HlPrimaryCross,
    HlSecondaryCross,
    HlMiddleCross,
    HlFollow,
    HlAuto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Grip,
    Record,
    Toggle(ToggleId),
    Arrow(ToggleId),
    Options,
    Cancel,
    PanelClose,
    Tab(usize),
    Combo(ComboId),
    Refresh,
    Slider(SliderId),
    NumInc(NumField),
    NumDec(NumField),
    NumField(NumField),
    Check(CheckId),
    Swatch(u8),
}

#[derive(Clone)]
enum BarKind {
    Grip,
    Record,
    Toggle { on: bool, label: &'static str, status: bool },
    Arrow { label: &'static str },
    Options,
    Close,
}

#[derive(Clone)]
struct BarCtl {
    act: Act,
    rect: UiRect,
    kind: BarKind,
    icon: &'static IconDef,
    enabled: bool,
    scroll: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PColor {
    Text,
    Muted,
    Accent,
}

#[derive(Clone)]
enum PKind {
    Text { text: String, spec: TextSpec, color: PColor },
    Combo { text: String, enabled: bool },
    IconBtn { icon: &'static IconDef, enabled: bool },
    Slider { fraction: f32, enabled: bool },
    Num { text: String, enabled: bool },
    Check { label: String, checked: bool, enabled: bool },
    Tab { label: String, selected: bool },
    Preview,
    Swatch { color: Color, enabled: bool },
    Help { text: String },
}

#[derive(Clone)]
struct PItem {
    act: Option<Act>,
    rect: UiRect,
    kind: PKind,
}

#[derive(Clone)]
struct Layout {
    w: f32,
    h: f32,
    bar: Vec<BarCtl>,
    error: Option<(UiRect, String)>,
    panel_rect: Option<UiRect>,
    title: Option<(UiRect, String)>,
    items: Vec<PItem>,
    bar_clip: Option<UiRect>,
    input_max_scroll: f32,
}

impl Layout {
    fn hit_act(&self, x: f32, y: f32) -> Option<Act> {
        for it in self.items.iter().rev() {
            if let Some(a) = it.act {
                if it.rect.contains(x, y) && self.act_enabled(a) {
                    return Some(a);
                }
            }
        }
        for b in self.bar.iter().rev() {
            if b.rect.contains(x, y) && b.enabled {
                if b.scroll {
                    if let Some(clip) = self.bar_clip {
                        if !clip.contains(x, y) {
                            continue;
                        }
                    }
                }
                return Some(b.act);
            }
        }
        None
    }
    fn act_enabled(&self, a: Act) -> bool {
        match a {
            Act::Combo(_) | Act::Refresh | Act::NumField(_) | Act::NumInc(_) | Act::NumDec(_) | Act::Check(_) | Act::Tab(_) | Act::PanelClose | Act::Swatch(_) => true,
            Act::Slider(_) => true,
            _ => true,
        }
    }
    fn rect_of(&self, a: Act) -> Option<UiRect> {
        self.items.iter().find(|i| i.act == Some(a)).map(|i| i.rect)
            .or_else(|| self.bar.iter().find(|b| b.act == a).map(|b| b.rect))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelKind {
    AudioSys,
    AudioMic,
    Camera,
    Highlighter,
    Options,
}

struct PopupRequest {
    anchor: (i32, i32),
    min_w: f32,
    items: Vec<(String, bool)>,
    style: MenuStyle,
    then: PopupResult,
}

enum PopupResult {
    StartDelay,
    Combo(ComboId),
}

pub fn run(cfg: &mut Config, region: Rect, events: EventHandles, debug_ui_capture: bool) -> Result<bool, String> {
    let gfx = Gfx::new()?;
    let lists = devices::enumerate();
    let mut state = Box::new(State {
        gfx,
        hwnd: HWND::default(),
        border_hwnd: HWND::default(),
        layer: None,
        border_layer: None,
        cfg: cfg.clone(),
        region,
        scale: 1.0,
        win_x: 0,
        win_y: 0,
        placed: false,
        palette: if cfg.dark_theme { theme::dark() } else { theme::light() },
        panel: None,
        options_tab: 0,
        cam_tab: 0,
        devices: lists,
        hover: None,
        pressed: None,
        dragging: false,
        drag_pointer: (0, 0),
        drag_origin: (0, 0),
        slider_drag: None,
        focused_num: None,
        num_edit: String::new(),
        pending: None,
        popup: None,
        events,
        done: false,
        result: false,
        debug_ui_capture,
        last_paint: std::time::Instant::now(),
        tip: None,
        tip_hover: None,
        tip_since: std::time::Instant::now(),
        tip_shown: None,
        input_scroll: 0.0,
    });

    unsafe {
        if !CLASSES_READY.swap(true, Ordering::SeqCst) {
            register_classes();
        }
        let hinst = crate::ui::module_instance();
        let ptr = (&mut *state) as *mut State;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS_SETUP,
            w!("Built-in screen recorder"),
            WS_POPUP,
            100,
            100,
            100,
            100,
            None,
            None,
            Some(hinst),
            Some(ptr as *const core::ffi::c_void),
        )
        .map_err(|e| format!("create setup bar: {e}"))?;
        let border_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            CLASS_SETUP_BORDER,
            w!("WinRec setup border"),
            WS_POPUP,
            0,
            100,
            100,
            100,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|e| format!("create setup border: {e}"))?;
        state.hwnd = hwnd;
        state.border_hwnd = border_hwnd;
        let sc = crate::ui::scale_of(hwnd);
        state.scale = if sc > 0.25 { sc } else { 1.0 };
        state.layer = Layer::new(&state.gfx, hwnd, state.scale).ok();
        state.border_layer = Layer::new(&state.gfx, border_hwnd, state.scale).ok();
        state.tip = Tooltip::new(&state.gfx, state.scale);
        state.initial_place();
        state.refresh();
        crate::ui::focus_window(hwnd);
        crate::ui::show_noactivate(border_hwnd);
        let _ = debug_ui_capture;
        state.refresh();
    }

    let mut msg = MSG::default();
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if state.done {
            break;
        }
        state.tick();
        if state.done {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }

    let hwnd = state.hwnd;
    let bh = state.border_hwnd;
    let result = state.result;
    *cfg = state.cfg.clone();
    if let Some(t) = state.tip.as_mut() {
        t.destroy();
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
        let _ = DestroyWindow(bh);
    }
    drop(state);
    Ok(result)
}

unsafe fn register_classes() {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    let hinst = GetModuleHandleW(None).unwrap_or(HMODULE(std::ptr::null_mut()));
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(setup_proc),
        hInstance: HINSTANCE(hinst.0),
        lpszClassName: CLASS_SETUP,
        ..Default::default()
    };
    let _ = RegisterClassExW(&wc);
    let wc2 = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(setup_border_proc),
        hInstance: HINSTANCE(hinst.0),
        lpszClassName: CLASS_SETUP_BORDER,
        ..Default::default()
    };
    let _ = RegisterClassExW(&wc2);
}

unsafe extern "system" fn setup_border_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn state_of(hwnd: HWND) -> Option<&'static mut State> {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut State;
    if p.is_null() { None } else { Some(unsafe { &mut *p }) }
}

unsafe extern "system" fn setup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEMOVE => {
            if let Some(st) = state_of(hwnd) {
                st.on_mouse_move(lp);
            }
            LRESULT(0)
        }
        WM_MOUSE_LEAVE => {
            if let Some(st) = state_of(hwnd) {
                if st.pressed.is_none() && st.slider_drag.is_none() {
                    st.hover = None;
                    st.refresh();
                }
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
        WM_MOUSEWHEEL => {
            if let Some(st) = state_of(hwnd) {
                let delta = crate::ui::wheel_delta(wp);
                if delta != 0 {
                    let l = st.build_layout();
                    if l.input_max_scroll > 0.0 {
                        let step = if delta > 0 { -48.0 } else { 48.0 };
                        st.input_scroll = (st.input_scroll + step).clamp(0.0, l.input_max_scroll);
                        st.refresh();
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(st) = state_of(hwnd) {
                st.on_key(wp.0 as u16);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(st) = state_of(hwnd) {
                st.on_char(wp.0 as u32);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if let Some(st) = state_of(hwnd) {
                let (cx, cy) = crate::ui::cursor_pos();
                let x = (cx - st.win_x) as f32 / st.scale;
                let y = (cy - st.win_y) as f32 / st.scale;
                let layout = st.build_layout();
                let cur = if st.dragging {
                    LoadCursorW(None, IDC_SIZEALL).unwrap_or_default()
                } else if let Some(Act::Grip) = layout.hit_act(x, y) {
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
                st.done = true;
                st.result = false;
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

struct State {
    gfx: Gfx,
    hwnd: HWND,
    border_hwnd: HWND,
    layer: Option<Layer>,
    border_layer: Option<Layer>,
    cfg: Config,
    region: Rect,
    scale: f32,
    win_x: i32,
    win_y: i32,
    placed: bool,
    palette: Palette,
    panel: Option<PanelKind>,
    options_tab: usize,
    cam_tab: usize,
    devices: DeviceLists,
    hover: Option<Act>,
    pressed: Option<Act>,
    dragging: bool,
    drag_pointer: (i32, i32),
    drag_origin: (i32, i32),
    slider_drag: Option<SliderId>,
    focused_num: Option<NumField>,
    num_edit: String,
    pending: Option<Act>,
    popup: Option<PopupRequest>,
    events: EventHandles,
    done: bool,
    result: bool,
    debug_ui_capture: bool,
    last_paint: std::time::Instant,
    tip: Option<Tooltip>,
    tip_hover: Option<Act>,
    tip_since: std::time::Instant,
    tip_shown: Option<String>,
    input_scroll: f32,
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn digital_clip(viewport_w: f32, natural_w: f32) -> bool {
    viewport_w + 0.5 < natural_w
}

fn truncate(gfx: &Gfx, text: &str, spec: &TextSpec, max_w: f32) -> String {
    let (w, _) = gfx.measure(text, spec, 100000.0);
    if w <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut test = out.clone();
        test.push(ch);
        test.push('…');
        if gfx.measure(&test, spec, 100000.0).0 > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

impl State {
    fn ui_font(&self) -> TextSpec {
        TextSpec::ui(13.0)
    }

    fn source_available(&self, t: ToggleId) -> bool {
        match t {
            ToggleId::SystemAudio => {
                if self.cfg.system_audio_device.is_empty() {
                    self.devices.default_system.is_some()
                } else {
                    self.devices.system.iter().any(|d| d.id == self.cfg.system_audio_device)
                }
            }
            ToggleId::Mic => {
                if self.cfg.mic_device.is_empty() {
                    self.devices.default_mic.is_some()
                } else {
                    self.devices.mic.iter().any(|d| d.id == self.cfg.mic_device)
                }
            }
            ToggleId::Camera => {
                if self.cfg.camera_device.is_empty() {
                    self.devices.default_camera.is_some()
                } else {
                    self.devices.cameras.iter().any(|d| d.id == self.cfg.camera_device)
                }
            }
            _ => true,
        }
    }

    fn toggle_value(&self, t: ToggleId) -> bool {
        match t {
            ToggleId::Delay => self.cfg.start_delay_enabled,
            ToggleId::SystemAudio => self.cfg.system_audio,
            ToggleId::Mic => self.cfg.mic,
            ToggleId::Camera => self.cfg.camera,
            ToggleId::Cursor => self.cfg.cursor,
            ToggleId::Highlighter => self.cfg.mouse_highlighter,
        }
    }

    fn set_toggle(&mut self, t: ToggleId, v: bool) {
        match t {
            ToggleId::Delay => self.cfg.start_delay_enabled = v,
            ToggleId::SystemAudio => { self.cfg.system_audio = v; self.sync_legacy_audio(); }
            ToggleId::Mic => { self.cfg.mic = v; self.sync_legacy_audio(); }
            ToggleId::Camera => self.cfg.camera = v,
            ToggleId::Cursor => self.cfg.cursor = v,
            ToggleId::Highlighter => self.cfg.mouse_highlighter = v,
        }
    }

    fn sync_legacy_audio(&mut self) {
        self.cfg.audio = if self.cfg.system_audio {
            crate::audio::AudioSource::System
        } else if self.cfg.mic {
            crate::audio::AudioSource::Mic
        } else {
            crate::audio::AudioSource::None
        };
    }

    fn missing_source(&self) -> Option<(ToggleId, &'static str)> {
        if self.cfg.system_audio && !self.source_available(ToggleId::SystemAudio) {
            return Some((ToggleId::SystemAudio, "Unavailable output device"));
        }
        if self.cfg.mic && !self.source_available(ToggleId::Mic) {
            return Some((ToggleId::Mic, "Unavailable microphone"));
        }
        if self.cfg.camera && !self.source_available(ToggleId::Camera) {
            return Some((ToggleId::Camera, "Camera unavailable"));
        }
        None
    }

    fn toggle_label(t: ToggleId) -> &'static str {
        match t {
            ToggleId::Delay => "Start delay",
            ToggleId::SystemAudio => "System audio",
            ToggleId::Mic => "Microphone",
            ToggleId::Camera => "Camera",
            ToggleId::Cursor => "Cursor",
            ToggleId::Highlighter => "Mouse highlighter",
        }
    }

    fn toggle_icon(t: ToggleId, on: bool) -> &'static IconDef {
        match t {
            ToggleId::Delay => if on { &ic::TIMER } else { &ic::TIMER_OFF },
            ToggleId::SystemAudio => if on { &ic::VOLUME } else { &ic::MUTE },
            ToggleId::Mic => if on { &ic::MICROPHONE } else { &ic::MICROPHONE_OFF },
            ToggleId::Camera => if on { &ic::WEBCAM } else { &ic::WEBCAM_OFF },
            ToggleId::Cursor => &ic::POINTER,
            ToggleId::Highlighter => &ic::POINTER_CLICK,
        }
    }

    fn button_base_width(&self, label: &str, status: bool) -> f32 {
        if !self.cfg.show_labels {
            return 38.0;
        }
        let mut w = 20.0 + 2.0 + 16.0 + 6.0 + self.gfx.measure(label, &TextSpec::ui(13.0), 100000.0).0;
        if status {
            w += 6.0 + self.gfx.measure("On", &TextSpec::ui(11.0), 100000.0).0;
        }
        w.max(38.0)
    }

    fn start_delay_detail(&self) -> String {
        if !self.cfg.start_delay_enabled {
            "Off".to_string()
        } else {
            match self.cfg.start_delay_secs {
                x if (x - 1.0).abs() < 0.01 => "1 second".to_string(),
                x if (x - 2.0).abs() < 0.01 => "2 seconds".to_string(),
                x if (x - 3.0).abs() < 0.01 => "3 seconds".to_string(),
                x if (x - 4.0).abs() < 0.01 => "4 seconds".to_string(),
                x if (x - 5.0).abs() < 0.01 => "5 seconds".to_string(),
                x => format!("{x:.2} seconds"),
            }
        }
    }

    fn initial_place(&mut self) {
        let layout = self.build_layout();
        let w_px = (layout.w * self.scale).ceil() as i32;
        let h_px = (layout.h * self.scale).ceil() as i32;
        self.win_x = self.region.x;
        self.win_y = self.region.y;
        self.place_near_region(w_px, h_px);
        self.placed = true;
    }

    /// ShareX ScreenRecorderBarWindow.PositionNearRegion: prefer above the region (inside edge if no room).
    fn place_near_region(&mut self, w_px: i32, h_px: i32) {
        let r = self.region;
        let work = capture::monitor_work_area_for_rect(r)
            .or_else(|| {
                let vs = capture::virtual_screen_rect();
                Some(vs)
            })
            .unwrap();
        let gap = (8.0 * self.scale).ceil() as i32;
        let mut top = r.y - h_px - gap;
        if top < work.y {
            top = r.y.max(work.y) + gap;
        }
        let mut left = r.x.max(work.x);
        let mut right = (r.x + r.w).min(work.x + work.w);
        if right <= left {
            left = work.x;
            right = work.x + work.w;
        }
        let x = left + (right - left - w_px) / 2;
        self.win_x = x;
        self.win_y = top;
        self.clamp_window(w_px, h_px);
    }

    fn clamp_window(&mut self, w_px: i32, h_px: i32) {
        let work = capture::monitor_work_area_for_rect(Rect {
            x: self.win_x + w_px / 2,
            y: self.win_y + h_px / 2,
            w: 1,
            h: 1,
        })
        .or_else(|| Some(capture::virtual_screen_rect()))
        .unwrap();
        let max_x = work.x + work.w - w_px;
        let max_y = work.y + work.h - h_px;
        self.win_x = self.win_x.clamp(work.x, max_x.max(work.x));
        self.win_y = self.win_y.clamp(work.y, max_y.max(work.y));
    }

    fn max_window_width_dip(&self) -> f32 {
        let work = capture::monitor_work_area_for_rect(self.region).or_else(|| Some(capture::virtual_screen_rect())).unwrap();
        (work.w as f32 / self.scale - 16.0).max(280.0)
    }

    // -----------------------------------------------------------------------
    // Layout
    // -----------------------------------------------------------------------

    fn build_layout(&self) -> Layout {
        let gfx = &self.gfx;
        let labels = self.cfg.show_labels;
        let mut bar: Vec<BarCtl> = Vec::new();
        let mut x = 3.0f32;
        let row_y = 3.0f32;
        let btn_y = row_y + 2.0;

        // Grip (24x36, no margin).
        bar.push(BarCtl {
            act: Act::Grip,
            rect: UiRect::new(x, btn_y, 24.0, BTN_H),
            kind: BarKind::Grip,
            scroll: false,
            icon: &ic::GRIP,
            enabled: true,
        });
        x += 24.0;

        // Record button.
        let rec_w = if labels {
            (20.0 + 2.0 + 16.0 + 6.0 + gfx.measure("Record", &TextSpec::ui(13.0), 100000.0).0).max(38.0)
        } else {
            38.0
        };
        x += 3.0;
        let rec_enabled = self.missing_source().is_none();
        bar.push(BarCtl {
            act: Act::Record,
            rect: UiRect::new(x, btn_y, rec_w, BTN_H),
            kind: BarKind::Record,
            scroll: false,
            icon: &ic::CIRCLE,
            enabled: rec_enabled,
        });
        x += rec_w + 3.0;

        // Start delay split.
        let delay_w = self.button_base_width("Start delay", true);
        let delay_on = self.cfg.start_delay_enabled;
        bar.push(BarCtl {
            act: Act::Toggle(ToggleId::Delay),
            rect: UiRect::new(x, btn_y, delay_w, BTN_H),
            kind: BarKind::Toggle { on: delay_on, label: "Start delay", status: true },
            scroll: false,
            icon: Self::toggle_icon(ToggleId::Delay, delay_on),
            enabled: true,
        });
        x += delay_w;
        bar.push(BarCtl {
            act: Act::Arrow(ToggleId::Delay),
            rect: UiRect::new(x, btn_y, 30.0, BTN_H),
            kind: BarKind::Arrow { label: "Start delay options" },
            scroll: false,
            icon: &ic::CHEVRON_DOWN,
            enabled: true,
        });
        x += 30.0 + 3.0;

        // Inputs row: System audio, Microphone, Camera, Cursor, Mouse highlighter.
        // It lives in a clipped viewport between the action group and the pinned Options/Close buttons.
        let inputs_start = x;
        let mut input_indices: Vec<usize> = Vec::new();
        let inputs = [ToggleId::SystemAudio, ToggleId::Mic, ToggleId::Camera, ToggleId::Cursor, ToggleId::Highlighter];
        for t in inputs {
            if t == ToggleId::Cursor {
                x += 3.0;
                let w = self.button_base_width("Cursor", false);
                let on = self.cfg.cursor;
                input_indices.push(bar.len());
                bar.push(BarCtl {
                    act: Act::Toggle(t),
                    rect: UiRect::new(x, btn_y, w, BTN_H),
                    kind: BarKind::Toggle { on, label: "Cursor", status: false },
                    icon: &ic::POINTER,
                    enabled: true,
                    scroll: true,
                });
                x += w + 3.0;
                continue;
            }
            x += 3.0;
            let label = Self::toggle_label(t);
            let has_value = !matches!(t, ToggleId::Highlighter);
            let w = self.button_base_width(label, has_value);
            let on = self.toggle_value(t);
            let is_source = matches!(t, ToggleId::SystemAudio | ToggleId::Mic | ToggleId::Camera);
            let enabled = if is_source { on || self.source_available(t) } else { true };
            input_indices.push(bar.len());
            bar.push(BarCtl {
                act: Act::Toggle(t),
                rect: UiRect::new(x, btn_y, w, BTN_H),
                kind: BarKind::Toggle { on, label, status: has_value },
                icon: Self::toggle_icon(t, on),
                enabled,
                scroll: true,
            });
            x += w;
            input_indices.push(bar.len());
            bar.push(BarCtl {
                act: Act::Arrow(t),
                rect: UiRect::new(x, btn_y, 30.0, BTN_H),
                kind: BarKind::Arrow { label: match t {
                    ToggleId::SystemAudio => "System audio options",
                    ToggleId::Mic => "Microphone options",
                    ToggleId::Camera => "Camera options",
                    ToggleId::Highlighter => "Mouse highlighter options",
                    _ => "Options",
                } },
                icon: &ic::CHEVRON_DOWN,
                enabled: true,
                scroll: true,
            });
            x += 30.0 + 3.0;
        }
        let inputs_end = x;
        let inputs_natural_w = inputs_end - inputs_start;

        // Options and Cancel columns, pinned to the right edge when the window is narrower than natural.
        let opt_w = if labels {
            (20.0 + 2.0 + 16.0 + 6.0 + gfx.measure("Options", &TextSpec::ui(13.0), 100000.0).0).max(38.0)
        } else {
            38.0
        };
        let cancel_w = 28.0;
        let natural_w = (inputs_end + 3.0 + opt_w + 3.0 + cancel_w + 3.0).max(160.0);
        let w = natural_w.min(self.max_window_width_dip()).max(160.0);
        let cancel_x = w - 3.0 - cancel_w;
        let options_x = cancel_x - 3.0 - opt_w;
        let viewport_x = inputs_start;
        let viewport_w = (options_x - 3.0 - viewport_x).max(0.0);
        let input_max_scroll = (inputs_natural_w - viewport_w).max(0.0);
        let scroll = self.input_scroll.clamp(0.0, input_max_scroll);
        let shift = (viewport_x - inputs_start) - scroll;
        for idx in input_indices {
            bar[idx].rect.x += shift;
        }
        bar.push(BarCtl {
            act: Act::Options,
            rect: UiRect::new(options_x, btn_y, opt_w, BTN_H),
            kind: BarKind::Options,
            icon: &ic::SETTINGS,
            enabled: true,
            scroll: false,
        });
        bar.push(BarCtl {
            act: Act::Cancel,
            rect: UiRect::new(cancel_x, row_y + 6.0, 28.0, 28.0),
            kind: BarKind::Close,
            icon: &ic::CLOSE,
            enabled: true,
            scroll: false,
        });
        let bar_clip = if digital_clip(viewport_w, inputs_natural_w) {
            Some(UiRect::new(viewport_x, 0.0, viewport_w, 46.0))
        } else {
            None
        };
        let mut x = w;
        let mut y = 3.0 + 40.0;

        // Error message (between bar and panel).
        let mut error = None;
        if let Some((_id, msg)) = self.missing_source() {
            let spec = TextSpec::semi(13.0);
            let (tw, th) = gfx.measure(msg, &spec, (w - 8.0).min(550.0));
            let er = UiRect::new(5.0, y + 6.0, (w - 10.0).min(550.0), th.max(18.0));
            error = Some((er, msg.to_string()));
            y = er.bottom() + 3.0;
        }

        // Panel.
        let mut panel_rect = None;
        let mut title = None;
        let mut items = Vec::new();
        if let Some(pk) = self.panel {
            y += 6.0;
            let py = y;
            let inner_x = 3.0 + 13.0;
            let inner_w = w - 6.0 - 26.0;
            let title_y = py + 13.0;
            let title_text = match pk {
                PanelKind::AudioSys => "System audio",
                PanelKind::AudioMic => "Microphone",
                PanelKind::Camera => "Camera",
                PanelKind::Highlighter => "Mouse highlighter",
                PanelKind::Options => "Options",
            };
            title = Some((UiRect::new(inner_x, title_y, inner_w - 34.0, 28.0), title_text.to_string()));
            let close_rect = UiRect::new(inner_x + inner_w - 28.0, title_y, 28.0, 28.0);
            items.push(PItem { act: Some(Act::PanelClose), rect: close_rect, kind: PKind::IconBtn { icon: &ic::CLOSE, enabled: true } });
            let content_y = title_y + 28.0 + 8.0;
            let content_h = self.build_panel(pk, inner_x, inner_w, content_y, &mut items);
            let panel_h = 13.0 + 28.0 + 8.0 + content_h + 12.0 + 1.0;
            panel_rect = Some(UiRect::new(3.0, py, w - 6.0, panel_h));
            y = py + panel_h + 3.0;
        } else {
            y += 3.0;
        }
        let h = y.max(46.0);
        let _ = x;
        Layout { w, h, bar, error, panel_rect, title, items, bar_clip, input_max_scroll }
    }

    fn add_text(items: &mut Vec<PItem>, rect: UiRect, text: impl Into<String>, spec: TextSpec, color: PColor) {
        items.push(PItem { act: None, rect, kind: PKind::Text { text: text.into(), spec, color } });
    }

    fn build_tabs(&self, x: f32, w: f32, y: f32, labels: &[&str], selected: usize, act_base: usize, items: &mut Vec<PItem>) {
        let mut tx = x;
        let h = 36.0;
        let mut tab_rects = Vec::new();
        for (i, label) in labels.iter().enumerate() {
            let spec = if i == selected { TextSpec::semi(14.0) } else { TextSpec::ui(14.0) };
            let tw = self.gfx.measure(label, &spec, 100000.0).0;
            let rw = (tw + 24.0).max(60.0);
            let r = UiRect::new(tx, y, rw, h);
            items.push(PItem { act: Some(Act::Tab(act_base + i)), rect: r, kind: PKind::Tab { label: label.to_string(), selected: i == selected } });
            tab_rects.push(r);
            tx += rw;
        }
        // Subtle bottom separator for the tab strip is drawn via a zero-act text item.
        let _ = tab_rects;
        let _ = w;
    }

    fn row_label(&self, items: &mut Vec<PItem>, x: f32, w: f32, y: f32, label: &str, control_w: f32) {
        let lw = (w - control_w - 12.0).max(10.0);
        let spec = TextSpec::ui(13.0);
        let (_, th) = self.gfx.measure(label, &spec, lw);
        Self::add_text(items, UiRect::new(x, y + (32.0 - th.max(18.0)) / 2.0, lw, th.max(18.0)), label, spec, PColor::Text);
    }

    fn add_num(&self, items: &mut Vec<PItem>, x: f32, y: f32, w: f32, field: NumField, enabled: bool) {
        let text = self.num_text(field);
        let r = UiRect::new(x, y, w, 32.0);
        items.push(PItem { act: Some(Act::NumField(field)), rect: r, kind: PKind::Num { text, enabled } });
        // Up/down spinner halves on the right (the Num control paints the glyphs).
        items.push(PItem { act: Some(Act::NumInc(field)), rect: UiRect::new(x + w - 28.0, y, 28.0, 16.0), kind: PKind::Text { text: String::new(), spec: TextSpec::ui(1.0), color: PColor::Muted } });
        items.push(PItem { act: Some(Act::NumDec(field)), rect: UiRect::new(x + w - 28.0, y + 16.0, 28.0, 16.0), kind: PKind::Text { text: String::new(), spec: TextSpec::ui(1.0), color: PColor::Muted } });
    }

    fn add_combo(&self, items: &mut Vec<PItem>, x: f32, y: f32, w: f32, id: ComboId, enabled: bool) {
        let text = self.combo_selected_text(id);
        items.push(PItem { act: Some(Act::Combo(id)), rect: UiRect::new(x, y, w, 32.0), kind: PKind::Combo { text, enabled } });
    }

    fn add_check(&self, items: &mut Vec<PItem>, x: f32, y: f32, w: f32, id: CheckId, label: &str, checked: bool, enabled: bool, h: f32) {
        items.push(PItem { act: Some(Act::Check(id)), rect: UiRect::new(x, y, w, h), kind: PKind::Check { label: label.to_string(), checked, enabled } });
    }

    fn combo_selected_text(&self, id: ComboId) -> String {
        match id {
            ComboId::SysDevice => {
                if self.cfg.system_audio_device.is_empty() {
                    match &self.devices.default_system {
                        Some(n) => format!("Default output device ({n})"),
                        None => "Default output device (Unavailable output device)".to_string(),
                    }
                } else {
                    self.devices.system.iter().find(|d| d.id == self.cfg.system_audio_device).map(|d| d.name.clone())
                        .unwrap_or_else(|| "Unavailable output device".to_string())
                }
            }
            ComboId::MicDevice => {
                if self.cfg.mic_device.is_empty() {
                    match &self.devices.default_mic {
                        Some(n) => format!("Default microphone ({n})"),
                        None => "Default microphone (Unavailable microphone)".to_string(),
                    }
                } else {
                    self.devices.mic.iter().find(|d| d.id == self.cfg.mic_device).map(|d| d.name.clone())
                        .unwrap_or_else(|| "Unavailable microphone".to_string())
                }
            }
            ComboId::CamDevice => {
                if self.cfg.camera_device.is_empty() {
                    match &self.devices.default_camera {
                        Some(n) => format!("First available camera ({n})"),
                        None => "No cameras detected".to_string(),
                    }
                } else {
                    self.devices.cameras.iter().find(|d| d.id == self.cfg.camera_device).map(|d| d.name.clone())
                        .unwrap_or_else(|| "Camera unavailable".to_string())
                }
            }
            ComboId::CamShape => ["Rectangle", "Circle"][self.cfg.camera_shape.min(1) as usize].to_string(),
            ComboId::CamPos => ["Top left", "Top right", "Bottom left", "Bottom right"][self.cfg.camera_position.min(3) as usize].to_string(),
            ComboId::CamRes => ["640 × 480", "1280 × 720", "1920 × 1080"][self.cfg.camera_resolution.min(2) as usize].to_string(),
            ComboId::HlMode => ["Circle highlight", "Ripple"][self.cfg.hl_mode.min(1) as usize].to_string(),
        }
    }

    fn num_text(&self, field: NumField) -> String {
        if self.focused_num == Some(field) {
            return self.num_edit.clone();
        }
        match field {
            NumField::Fps => format!("{}", self.cfg.fps),
            NumField::Bitrate => format!("{}", self.cfg.bitrate_kbps),
            NumField::Duration => format!("{:.1}", self.cfg.fixed_duration_secs),
            NumField::CamWidth => format!("{}", self.cfg.camera_width_percent),
            NumField::CamMargin => format!("{}", self.cfg.camera_margin),
            NumField::CamFps => format!("{}", self.cfg.camera_fps),
            NumField::HlRadius => format!("{}", self.cfg.hl_radius),
            NumField::HlFadeDelay => format!("{}", self.cfg.hl_fade_delay),
            NumField::HlFadeDuration => format!("{}", self.cfg.hl_fade_duration),
            NumField::HlRippleSize => format!("{}", self.cfg.hl_ripple_size),
            NumField::HlRippleIntensity => format!("{:.2}", self.cfg.hl_ripple_intensity),
            NumField::HlRippleDuration => format!("{}", self.cfg.hl_ripple_duration),
        }
    }

    fn num_bounds(field: NumField) -> (f32, f32, f32) {
        match field {
            NumField::Fps => (1.0, 120.0, 1.0),
            NumField::Bitrate => (100.0, 200000.0, 100.0),
            NumField::Duration => (0.1, 86400.0, 0.1),
            NumField::CamWidth => (5.0, 50.0, 1.0),
            NumField::CamMargin => (0.0, 1000.0, 1.0),
            NumField::CamFps => (1.0, 60.0, 1.0),
            NumField::HlRadius => (5.0, 500.0, 1.0),
            NumField::HlFadeDelay => (0.0, 10000.0, 10.0),
            NumField::HlFadeDuration => (0.0, 10000.0, 10.0),
            NumField::HlRippleSize => (10.0, 300.0, 1.0),
            NumField::HlRippleIntensity => (0.15, 1.35, 0.05),
            NumField::HlRippleDuration => (60.0, 2000.0, 10.0),
        }
    }

    fn num_value(&self, field: NumField) -> f32 {
        match field {
            NumField::Fps => self.cfg.fps as f32,
            NumField::Bitrate => self.cfg.bitrate_kbps as f32,
            NumField::Duration => self.cfg.fixed_duration_secs,
            NumField::CamWidth => self.cfg.camera_width_percent as f32,
            NumField::CamMargin => self.cfg.camera_margin as f32,
            NumField::CamFps => self.cfg.camera_fps as f32,
            NumField::HlRadius => self.cfg.hl_radius as f32,
            NumField::HlFadeDelay => self.cfg.hl_fade_delay as f32,
            NumField::HlFadeDuration => self.cfg.hl_fade_duration as f32,
            NumField::HlRippleSize => self.cfg.hl_ripple_size as f32,
            NumField::HlRippleIntensity => self.cfg.hl_ripple_intensity,
            NumField::HlRippleDuration => self.cfg.hl_ripple_duration as f32,
        }
    }

    fn set_num_value(&mut self, field: NumField, v: f32) {
        let (lo, hi, step) = Self::num_bounds(field);
        let v = v.clamp(lo, hi);
        let snapped = if step > 0.0 { (v / step).round() * step } else { v };
        let v = snapped.clamp(lo, hi);
        match field {
            NumField::Fps => self.cfg.fps = v.round() as u32,
            NumField::Bitrate => self.cfg.bitrate_kbps = (v / 100.0).round() as u32 * 100,
            NumField::Duration => self.cfg.fixed_duration_secs = (v * 10.0).round() / 10.0,
            NumField::CamWidth => self.cfg.camera_width_percent = v.round() as u32,
            NumField::CamMargin => self.cfg.camera_margin = v.round() as u32,
            NumField::CamFps => self.cfg.camera_fps = v.round() as u32,
            NumField::HlRadius => self.cfg.hl_radius = v.round() as u32,
            NumField::HlFadeDelay => self.cfg.hl_fade_delay = v.round() as u32,
            NumField::HlFadeDuration => self.cfg.hl_fade_duration = v.round() as u32,
            NumField::HlRippleSize => self.cfg.hl_ripple_size = v.round() as u32,
            NumField::HlRippleIntensity => self.cfg.hl_ripple_intensity = ((v * 20.0).round() / 20.0).clamp(0.15, 1.35),
            NumField::HlRippleDuration => self.cfg.hl_ripple_duration = ((v / 10.0).round() * 10.0).clamp(60.0, 2000.0) as u32,
        }
    }

    fn num_enabled(&self, field: NumField) -> bool {
        match field {
            NumField::Duration => self.cfg.fixed_duration_enabled,
            _ => true,
        }
    }

    // -----------------------------------------------------------------------
    // Panels
    // -----------------------------------------------------------------------

    // Returns content height. Coordinates are DIPs relative to the window.
    fn build_panel(&self, pk: PanelKind, x: f32, w: f32, y: f32, items: &mut Vec<PItem>) -> f32 {
        match pk {
            PanelKind::Options => self.build_options(x, w, y, items),
            PanelKind::AudioSys | PanelKind::AudioMic => self.build_audio(pk == PanelKind::AudioSys, x, w, y, items),
            PanelKind::Camera => self.build_camera(x, w, y, items),
            PanelKind::Highlighter => self.build_highlighter(x, w, y, items),
        }
    }

    fn build_options(&self, x: f32, w: f32, y: f32, items: &mut Vec<PItem>) -> f32 {
        self.build_tabs(x, w, y, &["Recording", "Bar"], self.options_tab, 0, items);
        let body = y + 40.0;
        if self.options_tab == 0 {
            let mut cy = body;
            let cw = 150.0;
            self.row_label(items, x, w, cy, "Screen recording FPS:", cw);
            self.add_num(items, x + w - cw, cy, cw, NumField::Fps, true);
            cy += 32.0 + 10.0;
            self.row_label(items, x, w, cy, "Video bitrate (kbps):", cw);
            self.add_num(items, x + w - cw, cy, cw, NumField::Bitrate, true);
            cy += 32.0 + 10.0;
            self.add_check(items, x, cy, w, CheckId::FixedDuration, "Use fixed duration", self.cfg.fixed_duration_enabled, true, 24.0);
            cy += 24.0 + 10.0;
            self.row_label(items, x, w, cy, "Duration (seconds):", cw);
            let en = self.cfg.fixed_duration_enabled;
            self.add_num(items, x + w - cw, cy, cw, NumField::Duration, en);
            cy += 32.0;
            (cy - y).max(1.0)
        } else {
            let mut cy = body;
            self.add_check(items, x, cy, w, CheckId::ShowBefore, "Show recorder bar before recording", self.cfg.show_before_recording, true, 24.0);
            cy += 24.0 + 10.0;
            self.add_check(items, x, cy, w, CheckId::ShowTimer, "Show recording timer", self.cfg.show_timer, true, 24.0);
            cy += 24.0 + 10.0;
            self.add_check(items, x, cy, w, CheckId::ShowLabels, "Show recording toolbar button labels", self.cfg.show_labels, true, 24.0);
            cy += 24.0;
            (cy - y).max(1.0)
        }
    }

    fn build_audio(&self, system: bool, x: f32, w: f32, y: f32, items: &mut Vec<PItem>) -> f32 {
        let refresh_w = 38.0;
        let combo_w = (w - refresh_w - 6.0).max(80.0);
        let id = if system { ComboId::SysDevice } else { ComboId::MicDevice };
        // ComboBox is 32 high, vertically centered in the 36-high device row.
        self.add_combo(items, x, y + 2.0, combo_w, id, true);
        items.push(PItem {
            act: Some(Act::Refresh),
            rect: UiRect::new(x + combo_w + 6.0, y, refresh_w, 36.0),
            kind: PKind::IconBtn { icon: &ic::REFRESH, enabled: true },
        });
        let mut cy = y + 36.0 + 10.0;
        let (gain, sid) = if system { (self.cfg.system_audio_gain, SliderId::SystemGain) } else { (self.cfg.mic_gain, SliderId::MicGain) };
        let pct = format!("{:.0}%", (gain * 100.0).round());
        Self::add_text(items, UiRect::new(x, cy, w - 60.0, 18.0), "Recording volume (%)", TextSpec::ui(13.0), PColor::Text);
        let (pw, _) = self.gfx.measure(&pct, &TextSpec::ui(13.0), 1000.0);
        Self::add_text(items, UiRect::new(x + w - pw - 2.0, cy, pw + 2.0, 18.0), pct, TextSpec::ui(13.0), PColor::Text);
        cy += 18.0 + 4.0;
        let frac = (gain / 4.0).clamp(0.0, 1.0);
        items.push(PItem {
            act: Some(Act::Slider(sid)),
            rect: UiRect::new(x, cy, w, 24.0),
            kind: PKind::Slider { fraction: frac, enabled: true },
        });
        cy += 24.0;
        (cy - y).max(1.0)
    }

    fn build_camera(&self, x: f32, w: f32, y: f32, items: &mut Vec<PItem>) -> f32 {
        self.build_tabs(x, w, y, &["Overlay", "Capture"], self.cam_tab, 0, items);
        let body = y + 40.0;
        let cw = 150.0;
        if self.cam_tab == 0 {
            let mut cy = body;
            let hint_spec = TextSpec::semi(12.0);
            let (_, hh) = self.gfx.measure("Layout preview", &hint_spec, w);
            Self::add_text(items, UiRect::new(x, cy, w, hh.max(16.0)), "Layout preview", hint_spec, PColor::Muted);
            cy += hh.max(16.0) + 10.0;
            items.push(PItem { act: None, rect: UiRect::new(x, cy, w, 140.0), kind: PKind::Preview });
            cy += 140.0 + 10.0;
            self.row_label(items, x, w, cy, "Shape:", cw);
            self.add_combo(items, x + w - cw, cy, cw, ComboId::CamShape, true);
            cy += 32.0 + 10.0;
            self.row_label(items, x, w, cy, "Placement:", cw);
            self.add_combo(items, x + w - cw, cy, cw, ComboId::CamPos, true);
            cy += 32.0 + 10.0;
            self.row_label(items, x, w, cy, "Width (% of recording):", cw);
            self.add_num(items, x + w - cw, cy, cw, NumField::CamWidth, true);
            cy += 32.0 + 10.0;
            self.row_label(items, x, w, cy, "Margin (pixels):", cw);
            self.add_num(items, x + w - cw, cy, cw, NumField::CamMargin, true);
            cy += 32.0;
            (cy - y).max(1.0)
        } else {
            let mut cy = body;
            self.row_label(items, x, w, cy, "Capture resolution:", cw);
            self.add_combo(items, x + w - cw, cy, cw, ComboId::CamRes, true);
            cy += 32.0 + 10.0;
            self.row_label(items, x, w, cy, "Camera FPS:", cw);
            self.add_num(items, x + w - cw, cy, cw, NumField::CamFps, true);
            cy += 32.0;
            (cy - y).max(1.0)
        }
    }

    // Low-level items in the mouse-highlighter panel are built by Hand in the Order of ShareX's control.
    fn build_highlighter(&self, x: f32, w: f32, y: f32, items: &mut Vec<PItem>) -> f32 {
        let cw = 150.0;
        let mut cy = y;
        self.row_label(items, x, w, cy, "Highlight mode:", cw);
        self.add_combo(items, x + w - cw, cy, cw, ComboId::HlMode, true);
        cy += 32.0 + 12.0;
        let ripple = self.cfg.hl_mode == 1;
        // Primary / Secondary / Middle: enabled checkbox + color swatch row.
        for (idx, (label, check, color)) in [
            ("Primary button color:", CheckId::HlPrimary, self.cfg.hl_primary_color),
            ("Secondary button color:", CheckId::HlSecondary, self.cfg.hl_secondary_color),
            ("Middle button color:", CheckId::HlMiddle, self.cfg.hl_middle_color),
        ].iter().enumerate() {
            let checked = match check {
                CheckId::HlPrimary => self.cfg.hl_primary,
                CheckId::HlSecondary => self.cfg.hl_secondary,
                _ => self.cfg.hl_middle,
            };
            let r = UiRect::new(x, cy, w, 24.0);
            items.push(PItem { act: Some(Act::Check(*check)), rect: r, kind: PKind::Check { label: label.to_string(), checked, enabled: true } });
            let sw = UiRect::new(x + w - 180.0 + 6.0, cy, 60.0, 24.0);
            items.push(PItem { act: Some(Act::Swatch(idx as u8)), rect: sw, kind: PKind::Swatch { color: Color::argb(*color), enabled: checked } });
            cy += 24.0 + 10.0;
            if ripple {
                let (cross_labels, cross_checked, cross_enabled) = match check {
                    CheckId::HlPrimary => ("Show crosshairs on primary button release", self.cfg.hl_primary_cross, self.cfg.hl_primary),
                    CheckId::HlSecondary => ("Show crosshairs on secondary button release", self.cfg.hl_secondary_cross, self.cfg.hl_secondary),
                    _ => ("Show crosshairs on middle button release", self.cfg.hl_middle_cross, self.cfg.hl_middle),
                };
                let cid = match check {
                    CheckId::HlPrimary => CheckId::HlPrimaryCross,
                    CheckId::HlSecondary => CheckId::HlSecondaryCross,
                    _ => CheckId::HlMiddleCross,
                };
                self.add_check(items, x, cy, w, cid, cross_labels, cross_checked, cross_enabled, 24.0);
                cy += 24.0 + 10.0;
            }
        }
        if !ripple {
            // Circle mode.
            let r = UiRect::new(x, cy, w, 24.0);
            items.push(PItem { act: Some(Act::Swatch(3)), rect: UiRect::new(x + w - 180.0 + 6.0, cy, 60.0, 24.0), kind: PKind::Swatch { color: Color::argb(self.cfg.hl_always_color), enabled: true } });
            Self::add_text(items, UiRect::new(x, cy, w - 190.0, 24.0), "Always highlight color:", TextSpec::ui(13.0), PColor::Text);
            cy += 24.0 + 8.0;
            let help = "Use a transparent color to disable the persistent highlight.";
            let hspec = TextSpec::ui(13.0);
            let (_, hh) = self.gfx.measure(help, &hspec, w);
            Self::add_text(items, UiRect::new(x, cy, w, hh.max(18.0)), help, hspec, PColor::Muted);
            cy += hh.max(18.0) + 10.0;
            for (label, field) in [("Radius (px):", NumField::HlRadius), ("Fade delay (ms):", NumField::HlFadeDelay), ("Fade duration (ms):", NumField::HlFadeDuration)] {
                self.row_label(items, x, w, cy, label, 180.0);
                self.add_num(items, x + w - 180.0, cy, 180.0, field, true);
                cy += 32.0 + 10.0;
            }
        } else {
            for (label, field) in [("Ripple size (px):", NumField::HlRippleSize), ("Ripple intensity:", NumField::HlRippleIntensity), ("Ripple duration (ms):", NumField::HlRippleDuration)] {
                self.row_label(items, x, w, cy, label, 180.0);
                self.add_num(items, x + w - 180.0, cy, 180.0, field, true);
                cy += 32.0 + 10.0;
            }
            self.add_check(items, x, cy, w, CheckId::HlFollow, "Follow cursor while a button is held", self.cfg.hl_follow_cursor, true, 24.0);
            cy += 24.0 + 12.0;
        }
        self.add_check(items, x, cy, w, CheckId::HlAuto, "Automatically activate when ShareX starts", self.cfg.hl_auto_activate, true, 24.0);
        cy += 24.0;
        (cy - y).max(1.0)
    }

    fn tooltip_text(&self, act: Act) -> Option<String> {
        let src_detail = |dev: &str, def: Option<&String>, default_label: &str, unavailable: &str| -> String {
            if dev.is_empty() {
                match def {
                    Some(n) => format!("{default_label} ({n})"),
                    None => format!("{default_label} ({unavailable})"),
                }
            } else {
                self.devices_matching_name(act, dev).unwrap_or_else(|| unavailable.to_string())
            }
        };
        match act {
            Act::Record => Some("Record".into()),
            Act::Grip => None,
            Act::Cancel | Act::PanelClose => Some("Close".into()),
            Act::Options => Some("Options".into()),
            Act::Refresh => Some("Refresh devices".into()),
            Act::Arrow(ToggleId::Delay) => Some("Start delay options".into()),
            Act::Arrow(ToggleId::SystemAudio) => Some("System audio options".into()),
            Act::Arrow(ToggleId::Mic) => Some("Microphone options".into()),
            Act::Arrow(ToggleId::Camera) => Some("Camera options".into()),
            Act::Arrow(ToggleId::Highlighter) => Some("Mouse highlighter options".into()),
            Act::Toggle(ToggleId::Delay) => Some(format!("Start delay\n{}", self.start_delay_detail())),
            Act::Toggle(ToggleId::SystemAudio) => Some(format!("System audio\n{}", src_detail(&self.cfg.system_audio_device, self.devices.default_system.as_ref(), "Default output device", "Unavailable output device"))),
            Act::Toggle(ToggleId::Mic) => Some(format!("Microphone\n{}", src_detail(&self.cfg.mic_device, self.devices.default_mic.as_ref(), "Default microphone", "Unavailable microphone"))),
            Act::Toggle(ToggleId::Camera) => Some(format!("Camera\n{}", if self.cfg.camera_device.is_empty() { match &self.devices.default_camera { Some(n) => format!("First available camera ({n})"), None => "No cameras detected".into() } } else { self.devices.cameras.iter().find(|d| d.id == self.cfg.camera_device).map(|d| d.name.clone()).unwrap_or_else(|| "Camera unavailable".into()) })),
            Act::Toggle(ToggleId::Cursor) => Some("Cursor".into()),
            Act::Toggle(ToggleId::Highlighter) => Some("Mouse highlighter".into()),
            _ => None,
        }
    }

    fn devices_matching_name(&self, act: Act, dev: &str) -> Option<String> {
        match act {
            Act::Toggle(ToggleId::SystemAudio) => self.devices.system.iter().find(|d| d.id == dev).map(|d| d.name.clone()),
            Act::Toggle(ToggleId::Mic) => self.devices.mic.iter().find(|d| d.id == dev).map(|d| d.name.clone()),
            Act::Toggle(ToggleId::Camera) => self.devices.cameras.iter().find(|d| d.id == dev).map(|d| d.name.clone()),
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    fn execute(&mut self, act: Act) {
        match act {
            Act::Grip => {}
            Act::Record => {
                if self.missing_source().is_none() {
                    self.done = true;
                    self.result = true;
                } else {
                    self.refresh();
                }
            }
            Act::Cancel => {
                self.done = true;
                self.result = false;
            }
            Act::PanelClose => {
                self.panel = None;
                self.focused_num = None;
                self.refresh();
            }
            Act::Options => {
                self.panel = if self.panel == Some(PanelKind::Options) { None } else { Some(PanelKind::Options) };
                self.focused_num = None;
                self.refresh();
            }
            Act::Toggle(t) => {
                let v = !self.toggle_value(t);
                self.set_toggle(t, v);
                self.focused_num = None;
                self.refresh();
            }
            Act::Arrow(t) => {
                match t {
                    ToggleId::Delay => {
                        let layout = self.build_layout();
                        if let Some(r) = layout.bar.iter().find(|b| b.act == Act::Arrow(ToggleId::Delay)).map(|b| b.rect) {
                            let ax = self.win_x + (r.x * self.scale).round() as i32;
                            let ay = self.win_y + (r.bottom() * self.scale).round() as i32;
                            let items = (1..=5).map(|s| {
                                let label = match s { 1 => "1 second", 2 => "2 seconds", 3 => "3 seconds", 4 => "4 seconds", _ => "5 seconds" };
                                (label.to_string(), (self.cfg.start_delay_secs - s as f32).abs() < 0.01)
                            }).collect();
                            self.popup = Some(PopupRequest { anchor: (ax, ay), min_w: 140.0, items, style: MenuStyle::Menu, then: PopupResult::StartDelay });
                        }
                    }
                    ToggleId::SystemAudio => { self.panel = if self.panel == Some(PanelKind::AudioSys) { None } else { Some(PanelKind::AudioSys) }; self.focused_num = None; self.refresh(); }
                    ToggleId::Mic => { self.panel = if self.panel == Some(PanelKind::AudioMic) { None } else { Some(PanelKind::AudioMic) }; self.focused_num = None; self.refresh(); }
                    ToggleId::Camera => { self.panel = if self.panel == Some(PanelKind::Camera) { None } else { Some(PanelKind::Camera) }; self.focused_num = None; self.refresh(); }
                    ToggleId::Highlighter => { self.panel = if self.panel == Some(PanelKind::Highlighter) { None } else { Some(PanelKind::Highlighter) }; self.focused_num = None; self.refresh(); }
                    ToggleId::Cursor => {}
                }
            }
            Act::Tab(i) => {
                if self.panel == Some(PanelKind::Options) {
                    self.options_tab = i;
                } else {
                    self.cam_tab = i;
                }
                self.focused_num = None;
                self.refresh();
            }
            Act::Combo(id) => {
                let layout = self.build_layout();
                if let Some(r) = layout.rect_of(Act::Combo(id)) {
                    let ax = self.win_x + (r.x * self.scale).round() as i32;
                    let ay = self.win_y + (r.bottom() * self.scale).round() as i32;
                    let (items, style) = self.combo_popup_items(id);
                    let min_w = r.w;
                    self.popup = Some(PopupRequest { anchor: (ax, ay), min_w, items, style, then: PopupResult::Combo(id) });
                }
            }
            Act::Refresh => {
                self.devices = devices::enumerate();
                self.refresh();
            }
            Act::Slider(_) => {}
            Act::NumInc(f) => {
                if !self.num_enabled(f) {
                    return;
                }
                let v = self.num_value(f) + Self::num_bounds(f).2;
                self.set_num_value(f, v);
                self.focused_num = None;
                self.refresh();
            }
            Act::NumDec(f) => {
                if !self.num_enabled(f) {
                    return;
                }
                let v = self.num_value(f) - Self::num_bounds(f).2;
                self.set_num_value(f, v);
                self.focused_num = None;
                self.refresh();
            }
            Act::NumField(f) => {
                if !self.num_enabled(f) {
                    return;
                }
                if self.focused_num == Some(f) {
                    self.commit_num();
                } else {
                    self.commit_num();
                    self.focused_num = Some(f);
                    self.num_edit = self.num_text(f);
                }
                self.refresh();
            }
            Act::Check(c) => {
                self.commit_num();
                match c {
                    CheckId::FixedDuration => self.cfg.fixed_duration_enabled = !self.cfg.fixed_duration_enabled,
                    CheckId::ShowBefore => self.cfg.show_before_recording = !self.cfg.show_before_recording,
                    CheckId::ShowTimer => self.cfg.show_timer = !self.cfg.show_timer,
                    CheckId::ShowLabels => self.cfg.show_labels = !self.cfg.show_labels,
                    CheckId::HlPrimary => self.cfg.hl_primary = !self.cfg.hl_primary,
                    CheckId::HlSecondary => self.cfg.hl_secondary = !self.cfg.hl_secondary,
                    CheckId::HlMiddle => self.cfg.hl_middle = !self.cfg.hl_middle,
                    CheckId::HlPrimaryCross => { if self.cfg.hl_primary { self.cfg.hl_primary_cross = !self.cfg.hl_primary_cross; } }
                    CheckId::HlSecondaryCross => { if self.cfg.hl_secondary { self.cfg.hl_secondary_cross = !self.cfg.hl_secondary_cross; } }
                    CheckId::HlMiddleCross => { if self.cfg.hl_middle { self.cfg.hl_middle_cross = !self.cfg.hl_middle_cross; } }
                    CheckId::HlFollow => self.cfg.hl_follow_cursor = !self.cfg.hl_follow_cursor,
                    CheckId::HlAuto => self.cfg.hl_auto_activate = !self.cfg.hl_auto_activate,
                }
                self.refresh();
            }
            Act::Swatch(which) => {
                let sw_enabled = match which { 0 => self.cfg.hl_primary, 1 => self.cfg.hl_secondary, 2 => self.cfg.hl_middle, _ => true };
                if !sw_enabled {
                    return;
                }
                let cycle = [0xFFFF3B30u32, 0xFFFF9500, 0xFFFFCC00, 0xFF34C759, 0xFF00C7BE, 0xFF32ADE6, 0xFF5856D6, 0xFFAF52DE, 0xFFFFFFFF, 0x00000000];
                let next = |cur: u32| -> u32 {
                    let idx = cycle.iter().position(|c| *c == cur).unwrap_or(0);
                    cycle[(idx + 1) % cycle.len()]
                };
                match which {
                    0 => self.cfg.hl_primary_color = next(self.cfg.hl_primary_color),
                    1 => self.cfg.hl_secondary_color = next(self.cfg.hl_secondary_color),
                    2 => self.cfg.hl_middle_color = next(self.cfg.hl_middle_color),
                    _ => self.cfg.hl_always_color = next(self.cfg.hl_always_color),
                }
                self.refresh();
            }
        }
    }

    fn combo_popup_items(&self, id: ComboId) -> (Vec<(String, bool)>, MenuStyle) {
        match id {
            ComboId::SysDevice => {
                let mut v = Vec::new();
                let def_label = match &self.devices.default_system {
                    Some(n) => format!("Default output device ({n})"),
                    None => "Default output device (Unavailable output device)".to_string(),
                };
                v.push((def_label, self.cfg.system_audio_device.is_empty()));
                for d in &self.devices.system {
                    v.push((d.name.clone(), self.cfg.system_audio_device == d.id));
                }
                if !self.cfg.system_audio_device.is_empty() && !self.devices.system.iter().any(|d| d.id == self.cfg.system_audio_device) {
                    v.push(("Unavailable output device".to_string(), true));
                }
                (v, MenuStyle::Dropdown)
            }
            ComboId::MicDevice => {
                let mut v = Vec::new();
                let def_label = match &self.devices.default_mic {
                    Some(n) => format!("Default microphone ({n})"),
                    None => "Default microphone (Unavailable microphone)".to_string(),
                };
                v.push((def_label, self.cfg.mic_device.is_empty()));
                for d in &self.devices.mic {
                    v.push((d.name.clone(), self.cfg.mic_device == d.id));
                }
                if !self.cfg.mic_device.is_empty() && !self.devices.mic.iter().any(|d| d.id == self.cfg.mic_device) {
                    v.push(("Unavailable microphone".to_string(), true));
                }
                (v, MenuStyle::Dropdown)
            }
            ComboId::CamDevice => {
                let mut v = Vec::new();
                let def_label = match &self.devices.default_camera {
                    Some(n) => format!("First available camera ({n})"),
                    None => "No cameras detected".to_string(),
                };
                v.push((def_label, self.cfg.camera_device.is_empty()));
                for d in &self.devices.cameras {
                    v.push((d.name.clone(), self.cfg.camera_device == d.id));
                }
                (v, MenuStyle::Dropdown)
            }
            ComboId::CamShape => (vec![("Rectangle".into(), self.cfg.camera_shape == 0), ("Circle".into(), self.cfg.camera_shape == 1)], MenuStyle::Dropdown),
            ComboId::CamPos => (
                ["Top left", "Top right", "Bottom left", "Bottom right"].iter().enumerate()
                    .map(|(i, s)| (s.to_string(), self.cfg.camera_position as usize == i)).collect(),
                MenuStyle::Dropdown,
            ),
            ComboId::CamRes => (
                ["640 × 480", "1280 × 720", "1920 × 1080"].iter().enumerate()
                    .map(|(i, s)| (s.to_string(), self.cfg.camera_resolution as usize == i)).collect(),
                MenuStyle::Dropdown,
            ),
            ComboId::HlMode => (vec![("Circle highlight".into(), self.cfg.hl_mode == 0), ("Ripple".into(), self.cfg.hl_mode == 1)], MenuStyle::Dropdown),
        }
    }

    fn apply_popup_choice(&mut self, then: PopupResult, index: usize) {
        match then {
            PopupResult::StartDelay => {
                self.cfg.start_delay_secs = (index + 1) as f32;
            }
            PopupResult::Combo(id) => match id {
                ComboId::SysDevice => {
                    self.cfg.system_audio_device = if index == 0 { String::new() } else { self.devices.system.get(index - 1).map(|d| d.id.clone()).unwrap_or_default() };
                }
                ComboId::MicDevice => {
                    self.cfg.mic_device = if index == 0 { String::new() } else { self.devices.mic.get(index - 1).map(|d| d.id.clone()).unwrap_or_default() };
                }
                ComboId::CamDevice => {
                    self.cfg.camera_device = if index == 0 { String::new() } else { self.devices.cameras.get(index - 1).map(|d| d.id.clone()).unwrap_or_default() };
                }
                ComboId::CamShape => self.cfg.camera_shape = index.min(1) as u32,
                ComboId::CamPos => self.cfg.camera_position = index.min(3) as u32,
                ComboId::CamRes => self.cfg.camera_resolution = index.min(2) as u32,
                ComboId::HlMode => self.cfg.hl_mode = index.min(1) as u32,
            },
        }
        self.refresh();
    }

    fn commit_num(&mut self) {
        if let Some(f) = self.focused_num.take() {
            if let Ok(v) = self.num_edit.trim().parse::<f32>() {
                self.set_num_value(f, v);
            }
            self.num_edit.clear();
        }
    }

    fn on_key(&mut self, vk: u16) {
        if self.focused_num.is_some() {
            if vk == VK_RETURN.0 {
                self.commit_num();
                self.refresh();
            } else if vk == VK_ESCAPE.0 {
                self.focused_num = None;
                self.num_edit.clear();
                self.refresh();
            } else if vk == VK_BACK.0 {
                self.num_edit.pop();
                self.refresh();
            }
            return;
        }
        if vk == VK_ESCAPE.0 {
            if self.panel.is_some() {
                self.panel = None;
                self.refresh();
            } else {
                self.done = true;
                self.result = false;
            }
        }
    }

    fn on_char(&mut self, ch: u32) {
        if self.focused_num.is_some() {
            let c = char::from_u32(ch);
            if let Some(c) = c {
                if c.is_ascii_digit() || c == '.' {
                    if self.num_edit.len() < 12 {
                        self.num_edit.push(c);
                        self.refresh();
                    }
                }
            }
        }
    }

    fn tick(&mut self) {
        unsafe {
            if WaitForSingleObject(self.events.stop, 0) == WAIT_OBJECT_0 || WaitForSingleObject(self.events.abort, 0) == WAIT_OBJECT_0 {
                let _ = ResetEvent(self.events.stop);
                let _ = ResetEvent(self.events.abort);
                self.done = true;
                self.result = false;
                return;
            }
            if WaitForSingleObject(self.events.toggle, 0) == WAIT_OBJECT_0 {
                let _ = ResetEvent(self.events.toggle);
                self.execute(Act::Record);
                if self.done { return; }
            }
        }
        // Hover tooltip after ~450ms dwell.
        if self.pressed.is_none() && self.slider_drag.is_none() && self.pending.is_none() && !self.dragging && self.popup.is_none() {
            if let Some(h) = self.tip_hover {
                if self.tip_shown.is_none() && self.tip_since.elapsed() >= Duration::from_millis(450) {
                    if let Some(text) = self.tooltip_text(h) {
                        if let Some(t) = self.tip.as_mut() {
                            let (cx, cy) = crate::ui::cursor_pos();
                            t.show(&self.gfx, &text, (cx, cy), self.scale, self.cfg.dark_theme);
                        }
                        self.tip_shown = Some(text);
                    }
                }
            }
        }
        if let Some(p) = self.popup.take() {
            let res = popup::show(self.hwnd, p.anchor.0, p.anchor.1, p.min_w, &p.items, self.cfg.dark_theme, p.style);
            if let Some(idx) = res {
                self.apply_popup_choice(p.then, idx);
            } else {
                self.refresh();
            }
            return;
        }
        if let Some(act) = self.pending.take() {
            self.execute(act);
            if self.pending.is_none() && !self.done {
                // execute() normally refreshed; nothing more to do here.
            }
        }
    }

    // -----------------------------------------------------------------------
    // Mouse input
    // -----------------------------------------------------------------------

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
        if self.dragging {
            let dx = cx - self.drag_pointer.0;
            let dy = cy - self.drag_pointer.1;
            self.win_x = self.drag_origin.0 + dx;
            self.win_y = self.drag_origin.1 + dy;
            let layout = self.build_layout();
            let w_px = (layout.w * self.scale).ceil() as i32;
            let h_px = (layout.h * self.scale).ceil() as i32;
            self.clamp_window(w_px, h_px);
            self.paint();
            return;
        }
        let x = (cx - self.win_x) as f32 / self.scale;
        let y = (cy - self.win_y) as f32 / self.scale;
        if let Some(sid) = self.slider_drag {
            self.update_slider(sid, x);
            return;
        }
        let layout = self.build_layout();
        let hover = if self.pressed.is_some() { self.pressed.or(layout.hit_act(x, y)) } else { layout.hit_act(x, y) };
        // For sliders, keep the Act::Slider hovered when the pointer is over the track.
        if hover != self.hover {
            self.hover = hover;
            if let Some(t) = self.tip.as_mut() {
                t.hide();
            }
            self.tip_hover = hover;
            self.tip_since = std::time::Instant::now();
            self.tip_shown = None;
            self.paint();
        }
        let _ = lp;
    }

    fn on_lbutton_down(&mut self, lp: LPARAM) {
        let x = crate::ui::loword(lp) as f32 / self.scale;
        let y = crate::ui::hiword(lp) as f32 / self.scale;
        if let Some(t) = self.tip.as_mut() {
            t.hide();
        }
        self.tip_hover = None;
        self.tip_shown = None;
        self.commit_num();
        let layout = self.build_layout();
        let Some(act) = layout.hit_act(x, y) else {
            self.focused_num = None;
            self.refresh();
            return;
        };
        if act == Act::Grip {
            let (cx, cy) = crate::ui::cursor_pos();
            self.dragging = true;
            self.drag_pointer = (cx, cy);
            self.drag_origin = (self.win_x, self.win_y);
            unsafe {
                SetCapture(self.hwnd);
            }
            return;
        }
        if let Act::Slider(sid) = act {
            self.slider_drag = Some(sid);
            self.update_slider(sid, x);
            unsafe {
                SetCapture(self.hwnd);
            }
            return;
        }
        self.pressed = Some(act);
        unsafe {
            SetCapture(self.hwnd);
        }
        self.paint();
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
        if self.slider_drag.is_some() {
            self.slider_drag = None;
            self.refresh();
            return;
        }
        let x = crate::ui::loword(lp) as f32 / self.scale;
        let y = crate::ui::hiword(lp) as f32 / self.scale;
        let down = self.pressed.take();
        let layout = self.build_layout();
        let up = layout.hit_act(x, y);
        if down.is_some() && down == up {
            if let Some(act) = up {
                self.pending = Some(act);
            }
        }
        self.paint();
    }

    fn update_slider(&mut self, sid: SliderId, x_dip: f32) {
        let layout = self.build_layout();
        let act = Act::Slider(sid);
        if let Some(r) = layout.rect_of(act) {
            // Thumb radius 10; track center travels from x+10 to right-10.
            let frac = ((x_dip - r.x - 10.0) / (r.w - 20.0).max(1.0)).clamp(0.0, 1.0);
            let val = (frac * 400.0 / 5.0).round() * 5.0 / 100.0;
            if sid == SliderId::SystemGain {
                self.cfg.system_audio_gain = val.clamp(0.0, 4.0);
            } else {
                self.cfg.mic_gain = val.clamp(0.0, 4.0);
            }
            self.refresh();
        }
    }

    // -----------------------------------------------------------------------
    // Painting
    // -----------------------------------------------------------------------

    fn refresh(&mut self) {
        let layout = self.build_layout();
        let w_px = (layout.w * self.scale).ceil() as i32;
        let h_px = (layout.h * self.scale).ceil() as i32;
        if self.placed {
            self.clamp_window(w_px, h_px);
        }
        self.paint();
    }

    fn paint(&mut self) {
        let layout = self.build_layout();
        let scale = self.scale;
        let palette = self.palette;
        let gfx = &self.gfx;
        let win_x = self.win_x;
        let win_y = self.win_y;
        let w = layout.w;
        let h = layout.h;
        let hover = self.hover;
        let pressed = self.pressed;
        let cfg = &self.cfg;
        if let Some(layer) = self.layer.as_mut() {
            let res = layer.paint(gfx, w, h, scale, win_x, win_y, |p| {
                paint_setup(p, &layout, cfg, palette, hover, pressed, self.focused_num.is_some());
            });
            if let Err(e) = res {
                log_line(format!("setupbar paint: {e}"));
            }
        }
        if let Some(layer) = self.border_layer.as_mut() {
            let r = self.region;
            let bw_dip = (r.w + 2) as f32 / scale;
            let bh_dip = (r.h + 2) as f32 / scale;
            let _ = layer.paint(gfx, bw_dip, bh_dip, scale, r.x - 1, r.y - 1, |p| {
                let rr = UiRect::new(0.5, 0.5, (bw_dip - 1.0).max(1.0), (bh_dip - 1.0).max(1.0));
                p.dashed_rect(rr, Color::argb(0xDC141414), 1.0, &[5.0, 5.0], 0.0);
                p.dashed_rect(rr, GOLD, 1.0, &[5.0, 5.0], 5.0);
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

fn fill_one_side(p: &Paint, r: UiRect, radius: f32, left: bool, right: bool, c: Color) {
    if left && right {
        p.fill_round_rect(r, radius, c);
    } else if left {
        p.fill_round_rect(r, radius, c);
        p.fill_rect(UiRect::new(r.x + radius, r.y, (r.w - radius).max(0.0), r.h), c);
    } else if right {
        p.fill_round_rect(r, radius, c);
        p.fill_rect(UiRect::new(r.x, r.y, (r.w - radius).max(0.0), r.h), c);
    } else {
        p.fill_rect(r, c);
    }
}

fn border_one_side(p: &Paint, r: UiRect, radius: f32, left: bool, right: bool, c: Color, bg: Color) {
    let rr = UiRect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0);
    p.stroke_round_rect(rr, radius, c, 1.0);
    if left && !right {
        // Square off the right side while keeping the top/bottom/right border lines.
        p.fill_rect(UiRect::new(r.right() - radius + 0.5, r.y + 1.0, radius, r.h - 2.0), bg);
        p.fill_rect(UiRect::new(r.right() - 1.0, r.y, 1.0, r.h), c);
    } else if right && !left {
        p.fill_rect(UiRect::new(r.x, r.y + 1.0, radius, r.h - 2.0), bg);
        p.fill_rect(UiRect::new(r.x, r.y, 1.0, r.h), c);
    }
}

fn paint_setup(p: &Paint, layout: &Layout, cfg: &Config, palette: Palette, hover: Option<Act>, pressed: Option<Act>, editing_num: bool) {
    let w = layout.w;
    let h = layout.h;
    // Card.
    p.fill_round_rect(UiRect::new(0.0, 0.0, w, h), 8.0, palette.bg_toolbar);
    p.stroke_round_rect(UiRect::new(0.5, 0.5, w - 1.0, h - 1.0), 7.5, palette.border, 1.0);

    // Bar controls (inputs are clipped to their scroll viewport between pinned action/option groups).
    let mut clip_active = false;
    for ctl in &layout.bar {
        if ctl.scroll && layout.bar_clip.is_some() && !clip_active {
            p.push_clip(layout.bar_clip.unwrap());
            clip_active = true;
        } else if !ctl.scroll && clip_active {
            p.pop_clip();
            clip_active = false;
        }
        let is_hover = hover == Some(ctl.act) && ctl.enabled;
        let is_pressed = pressed == Some(ctl.act) && ctl.enabled;
        match &ctl.kind {
            BarKind::Grip => {
                let col = if is_hover { palette.text } else { palette.text_secondary };
                p.icon(ctl.icon, ctl.rect.x + (ctl.rect.w - 16.0) / 2.0, ctl.rect.y + (ctl.rect.h - 16.0) / 2.0, 16.0, col, Some(palette.bg_toolbar));
            }
            BarKind::Record => {
                let bg = if !ctl.enabled {
                    blend(palette.bg_toolbar, palette.record_bg, 0.35)
                } else if is_pressed {
                    palette.record_pressed
                } else if is_hover {
                    palette.record_hover
                } else {
                    palette.record_bg
                };
                let border = if !ctl.enabled { bg } else { bg };
                p.fill_round_rect(ctl.rect, 4.0, bg);
                p.stroke_round_rect(UiRect::new(ctl.rect.x + 0.5, ctl.rect.y + 0.5, ctl.rect.w - 1.0, ctl.rect.h - 1.0), 3.5, border, 1.0);
                let fg = if ctl.enabled { Color::hex(0xFFFFFF) } else { Color::hex(0xFFFFFF).fade(0.35) };
                let label = "Record";
                if cfg.show_labels {
                    let spec = TextSpec::ui(13.0);
                    let tw = p.text_width(label, spec);
                    let total = 16.0 + 6.0 + tw;
                    let sx = ctl.rect.x + (ctl.rect.w - total) / 2.0;
                    let cy = ctl.rect.y + ctl.rect.h / 2.0;
                    p.icon(ctl.icon, sx, cy - 8.0, 16.0, fg, Some(bg));
                    p.text(label, UiRect::new(sx + 22.0, ctl.rect.y, tw + 4.0, ctl.rect.h), spec, fg);
                } else {
                    let cy = ctl.rect.y + ctl.rect.h / 2.0;
                    p.icon(ctl.icon, ctl.rect.x + (ctl.rect.w - 16.0) / 2.0, cy - 8.0, 16.0, fg, Some(bg));
                }
            }
            BarKind::Toggle { on, label, status } => {
                let split = !matches!(ctl.act, Act::Toggle(ToggleId::Cursor));
                let (fill, border_col, fg) = if *on {
                    (palette.accent_start, palette.accent_border, palette.accent_fg)
                } else if is_pressed {
                    (palette.control_bg, palette.control_border, palette.text)
                } else if is_hover {
                    (palette.control_hover, palette.control_border, palette.text)
                } else {
                    (palette.control_bg, palette.control_border, palette.text)
                };
                let (fill, border_col, fg) = if !ctl.enabled {
                    (blend(palette.bg_toolbar, fill, 0.35), blend(palette.bg_toolbar, border_col, 0.35), fg.fade(0.35))
                } else {
                    (fill, border_col, fg)
                };
                if split {
                    fill_one_side(p, ctl.rect, 5.0, true, false, fill);
                    border_one_side(p, ctl.rect, 5.0, true, false, border_col, fill);
                } else {
                    p.fill_round_rect(ctl.rect, 4.0, fill);
                    p.stroke_round_rect(UiRect::new(ctl.rect.x + 0.5, ctl.rect.y + 0.5, ctl.rect.w - 1.0, ctl.rect.h - 1.0), 3.5, border_col, 1.0);
                }
                let cy = ctl.rect.y + ctl.rect.h / 2.0;
                let icon_col_def = fg;
                if cfg.show_labels {
                    let lspec = TextSpec::ui(13.0);
                    let lw = p.text_width(label, lspec);
                    let sspec = TextSpec::ui(11.0);
                    let sw = if *status { p.text_width("On", sspec) + 6.0 } else { 0.0 };
                    let total = 16.0 + 6.0 + lw + if *status { 6.0 + sw - 6.0 } else { 0.0 };
                    let sx = ctl.rect.x + (ctl.rect.w - total) / 2.0;
                    p.icon(ctl.icon, sx, cy - 8.0, 16.0, icon_col_def, Some(fill));
                    p.text(label, UiRect::new(sx + 22.0, ctl.rect.y, lw + 4.0, ctl.rect.h), lspec, fg);
                    if *status {
                        p.text(if *on { "On" } else { "Off" }, UiRect::new(sx + 22.0 + lw + 6.0 + 1.0, ctl.rect.y, sw + 4.0, ctl.rect.h), sspec, fg.fade(0.8));
                    }
                } else {
                    p.icon(ctl.icon, ctl.rect.x + (ctl.rect.w - 16.0) / 2.0, cy - 8.0, 16.0, icon_col_def, Some(fill));
                }
            }
            BarKind::Arrow { label: _ } => {
                let (fill, border_col, fg) = if is_pressed {
                    (palette.control_bg, palette.control_border, palette.text)
                } else if is_hover {
                    (palette.control_hover, palette.control_border, palette.text)
                } else {
                    (palette.control_bg, palette.control_border, palette.text)
                };
                let fill = if !ctl.enabled { blend(palette.bg_toolbar, fill, 0.35) } else { fill };
                fill_one_side(p, ctl.rect, 5.0, false, true, fill);
                border_one_side(p, ctl.rect, 5.0, false, true, border_col, fill);
                p.icon(ctl.icon, ctl.rect.x + (ctl.rect.w - 16.0) / 2.0, ctl.rect.y + (ctl.rect.h - 16.0) / 2.0, 16.0, fg, Some(fill));
            }
            BarKind::Options => {
                let (fill, border_col, fg) = if is_pressed {
                    (palette.control_bg, palette.control_border, palette.text)
                } else if is_hover {
                    (palette.control_hover, palette.control_border, palette.text)
                } else {
                    (palette.control_bg, palette.control_border, palette.text)
                };
                p.fill_round_rect(ctl.rect, 4.0, fill);
                p.stroke_round_rect(UiRect::new(ctl.rect.x + 0.5, ctl.rect.y + 0.5, ctl.rect.w - 1.0, ctl.rect.h - 1.0), 3.5, border_col, 1.0);
                let cy = ctl.rect.y + ctl.rect.h / 2.0;
                if cfg.show_labels {
                    let spec = TextSpec::ui(13.0);
                    let tw = p.text_width("Options", spec);
                    let total = 16.0 + 6.0 + tw;
                    let sx = ctl.rect.x + (ctl.rect.w - total) / 2.0;
                    p.icon(ctl.icon, sx, cy - 8.0, 16.0, fg, Some(fill));
                    p.text("Options", UiRect::new(sx + 22.0, ctl.rect.y, tw + 4.0, ctl.rect.h), spec, fg);
                } else {
                    p.icon(ctl.icon, ctl.rect.x + (ctl.rect.w - 16.0) / 2.0, cy - 8.0, 16.0, fg, Some(fill));
                }
            }
            BarKind::Close => {
                let fill = if is_pressed {
                    palette.control_bg
                } else if is_hover {
                    palette.control_hover
                } else {
                    Color::rgba(0.0, 0.0, 0.0, 0.0)
                };
                if fill.a > 0.0 {
                    p.fill_round_rect(ctl.rect, 4.0, fill);
                }
                p.icon(ctl.icon, ctl.rect.x + (ctl.rect.w - 16.0) / 2.0, ctl.rect.y + (ctl.rect.h - 16.0) / 2.0, 16.0, palette.text, Some(palette.bg_toolbar));
            }
        }
    }

    if clip_active {
        p.pop_clip();
    }

    // Error line.
    if let Some((r, msg)) = &layout.error {
        p.text(msg, *r, TextSpec::semi(13.0), palette.text);
    }

    // Panel.
    if let Some(pr) = layout.panel_rect {
        p.fill_round_rect(pr, 6.0, palette.bg_panel);
        p.stroke_round_rect(UiRect::new(pr.x + 0.5, pr.y + 0.5, pr.w - 1.0, pr.h - 1.0), 5.5, palette.border, 1.0);
    }
    if let Some((title_rect, title)) = &layout.title {
        p.text(title, *title_rect, TextSpec::semi(13.0).valign(VAlign::Center), palette.text);
    }

    // Panel items.
    for it in &layout.items {
        let is_hover = it.act.map(|a| hover == Some(a)).unwrap_or(false);
        let is_pressed = it.act.map(|a| pressed == Some(a)).unwrap_or(false);
        match &it.kind {
            PKind::Text { text, spec, color } => {
                if text.is_empty() {
                    continue;
                }
                let c = match color {
                    PColor::Text => palette.text,
                    PColor::Muted => palette.text.fade(0.75),
                    PColor::Accent => palette.accent_text,
                };
                p.text(text, it.rect, *spec, c);
            }
            PKind::Combo { text, enabled } => {
                let r = it.rect;
                let bg = if !enabled {
                    blend(palette.bg_panel, palette.control_bg, 0.35)
                } else if is_hover {
                    palette.control_hover
                } else {
                    palette.control_bg
                };
                let fg = if *enabled { palette.text } else { palette.text.fade(0.35) };
                let bcol = if *enabled { palette.control_border } else { palette.control_border.fade(0.5) };
                p.fill_round_rect(r, 4.0, bg);
                p.stroke_round_rect(UiRect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0), 3.5, bcol, 1.0);
                let spec = TextSpec::ui(13.0);
                let t = truncate(p.gfx, text, &spec, r.w - 44.0);
                p.text(&t, UiRect::new(r.x + 10.0, r.y, r.w - 40.0, r.h), spec, fg);
                p.icon(&ic::CHEVRON_DOWN, r.right() - 10.0 - 16.0, r.y + (r.h - 16.0) / 2.0, 16.0, fg, Some(bg));
            }
            PKind::IconBtn { icon, enabled } => {
                let r = it.rect;
                let bg = if !*enabled {
                    blend(palette.bg_panel, palette.control_bg, 0.35)
                } else if is_pressed {
                    palette.control_bg
                } else if is_hover {
                    palette.control_hover
                } else {
                    palette.control_bg
                };
                let fg = if *enabled { palette.text } else { palette.text.fade(0.35) };
                // Panel close (transparent 28x28) vs standard ActionButton (border + radius 4 + 38 high).
                if r.w <= 30.0 && r.h <= 30.0 {
                    if is_hover || is_pressed {
                        p.fill_round_rect(r, 4.0, if is_pressed { palette.control_bg } else { palette.control_hover });
                    }
                    p.icon(icon, r.x + (r.w - 16.0) / 2.0, r.y + (r.h - 16.0) / 2.0, 16.0, fg, Some(if is_hover { palette.control_hover } else { palette.bg_panel }));
                } else {
                    p.fill_round_rect(r, 4.0, bg);
                    p.stroke_round_rect(UiRect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0), 3.5, palette.control_border, 1.0);
                    p.icon(icon, r.x + (r.w - 16.0) / 2.0, r.y + (r.h - 16.0) / 2.0, 16.0, fg, Some(bg));
                }
            }
            PKind::Slider { fraction, .. } => {
                let r = it.rect;
                let cy = r.y + 12.0;
                let x0 = r.x + 10.0;
                let x1 = r.right() - 10.0;
                let track_h = 4.0;
                p.fill_round_rect(UiRect::new(x0, cy - track_h / 2.0, (x1 - x0).max(1.0), track_h), 2.0, palette.control_bg);
                let frac = fraction.clamp(0.0, 1.0);
                let tx = x0 + (x1 - x0) * frac;
                if tx > x0 {
                    p.fill_round_rect(UiRect::new(x0, cy - track_h / 2.0, tx - x0, track_h), 2.0, palette.accent_start);
                }
                p.fill_ellipse(tx, cy, 10.0, 10.0, palette.accent_start);
                if is_hover || is_pressed {
                    p.fill_ellipse(tx, cy, 5.0, 5.0, palette.bg_panel);
                }
            }
            PKind::Num { text, enabled } => {
                let r = it.rect;
                let bg = if !*enabled {
                    blend(palette.bg_panel, palette.control_bg, 0.35)
                } else {
                    palette.control_bg
                };
                let fg = if *enabled { palette.text } else { palette.text.fade(0.35) };
                p.fill_round_rect(r, 4.0, bg);
                p.stroke_round_rect(UiRect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0), 3.5, palette.control_border, 1.0);
                let t = truncate(p.gfx, text, &TextSpec::ui(13.0), r.w - 40.0);
                p.text(&t, UiRect::new(r.x + 10.0, r.y, r.w - 38.0, r.h), TextSpec::ui(13.0), fg);
                // Spinner: divider + two chevrons.
                p.fill_rect(UiRect::new(r.right() - 29.0, r.y + 1.0, 1.0, r.h - 2.0), palette.control_border);
                let sc = if *enabled { palette.text.fade(0.75) } else { palette.text.fade(0.3) };
                let cx = r.right() - 14.0;
                let up_y = r.y + 10.0;
                let dn_y = r.bottom() - 10.0;
                p.icon(&ic::CHEVRON_DOWN, cx - 6.0, up_y - 8.0, 12.0, sc, Some(bg)); // rotated approximation: draw up as chevron flipped via lines
                // Draw proper up/down chevrons with lines instead of reusing the rotated icon.
                p.fill_rect(UiRect::new(cx - 14.0, up_y - 10.0, 24.0, 20.0), bg);
                let up = ui_chevron_up(cx, up_y, 4.0);
                for (x0, y0, x1, y1) in up {
                    p.line(x0, y0, x1, y1, sc, 1.5);
                }
                let dn = ui_chevron_down(cx, dn_y, 4.0);
                for (x0, y0, x1, y1) in dn {
                    p.line(x0, y0, x1, y1, sc, 1.5);
                }
            }
            PKind::Check { label, checked, enabled } => {
                let r = it.rect;
                let fg = if *enabled { palette.text } else { palette.text.fade(0.35) };
                let box_col = if *checked && *enabled { palette.accent_start } else if *enabled { palette.control_bg } else { palette.control_bg.fade(0.35) };
                let box_r = UiRect::new(r.x, r.y + (r.h - 20.0) / 2.0, 20.0, 20.0);
                p.fill_round_rect(box_r, 4.0, box_col);
                p.stroke_round_rect(UiRect::new(box_r.x + 0.5, box_r.y + 0.5, 19.0, 19.0), 3.5, if *checked && *enabled { palette.accent_border } else { palette.control_border }, 1.0);
                if *checked {
                    p.icon(&ic::CHECK, box_r.x + 2.5, box_r.y + 2.5, 15.0, if *enabled { palette.accent_fg } else { palette.accent_fg.fade(0.35) }, Some(box_col));
                }
                let spec = TextSpec::ui(13.0);
                let (_, th) = p.gfx.measure(label, &spec, r.w - 28.0);
                let _ = th;
                p.text(label, UiRect::new(r.x + 28.0, r.y, (r.w - 28.0).max(10.0), r.h), spec, fg);
            }
            PKind::Tab { label, selected } => {
                let r = it.rect;
                let spec = if *selected { TextSpec::semi(14.0) } else { TextSpec::ui(14.0) };
                let col = if *selected { palette.accent_text } else { palette.text.fade(0.8) };
                p.text(label, r, spec.align(Align::Center), col);
                if *selected {
                    p.fill_rect(UiRect::new(r.x + 12.0, r.bottom() - 3.0, r.w - 24.0, 2.0), palette.accent_start);
                }
            }
            PKind::Preview => {
                paint_camera_preview(p, it.rect, cfg, palette);
            }
            PKind::Swatch { color, enabled } => {
                let r = it.rect;
                let fg = palette.text;
                let _ = fg;
                let sw_rect = UiRect::new(r.x + 2.0, r.y + (r.h - 20.0) / 2.0, 28.0, 20.0);
                // Button background (standard 36-high button look, transparent? ShareX uses default Button styled 40px; here a compact swatch button).
                let a = if *enabled { 1.0 } else { 0.35 };
                let bg = Color::argb(0xFF2E2E2E).fade(a);
                p.fill_round_rect(r, 4.0, bg);
                p.stroke_round_rect(UiRect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0), 3.5, palette.control_border.fade(a), 1.0);
                // Checker for transparency behind the swatch.
                if color.a < 0.999 {
                    p.fill_rect(sw_rect, Color::hex(0x808080));
                }
                p.fill_rect(sw_rect, color.fade(a));
                p.stroke_rect(UiRect::new(sw_rect.x + 0.5, sw_rect.y + 0.5, sw_rect.w - 1.0, sw_rect.h - 1.0), Color::hex(0x808080), 1.0);
            }
            PKind::Help { text } => {
                p.text(text, it.rect, TextSpec::ui(12.0), palette.text.fade(0.6));
            }
        }
    }
    let _ = editing_num;
    let _ = h;
}

fn ui_chevron_up(cx: f32, cy: f32, s: f32) -> [(f32, f32, f32, f32); 2] {
    [(cx - s, cy + s / 2.0, cx, cy - s / 2.0), (cx, cy - s / 2.0, cx + s, cy + s / 2.0)]
}
fn ui_chevron_down(cx: f32, cy: f32, s: f32) -> [(f32, f32, f32, f32); 2] {
    [(cx - s, cy - s / 2.0, cx, cy + s / 2.0), (cx, cy + s / 2.0, cx + s, cy - s / 2.0)]
}

fn blend(a: Color, b: Color, t: f32) -> Color {
    Color::rgba(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        a.a + (b.a - a.a) * t,
    )
}

fn paint_camera_preview(p: &Paint, r: UiRect, cfg: &Config, palette: Palette) {
    // Dark preview area (resembles CameraLayoutPreview's recording-region backdrop).
    let bg = if palette.dark { Color::hex(0x1A1A1A) } else { Color::hex(0xE8E8EA) };
    p.fill_round_rect(r, 6.0, bg);
    p.stroke_round_rect(UiRect::new(r.x + 0.5, r.y + 0.5, r.w - 1.0, r.h - 1.0), 5.5, palette.separator, 1.0);
    // Region mock: 16:9 inside the preview, with 10px padding.
    let max_w = (r.w - 20.0).max(10.0);
    let max_h = (r.h - 20.0).max(10.0);
    let region_w = (max_h * 16.0 / 9.0).min(max_w);
    let region_h = region_w * 9.0 / 16.0;
    let rx = r.x + (r.w - region_w) / 2.0;
    let ry = r.y + (r.h - region_h) / 2.0;
    let region = UiRect::new(rx, ry, region_w, region_h);
    p.fill_rect(region, if palette.dark { Color::hex(0x2B2B2B) } else { Color::hex(0xD2D2D6) });
    p.stroke_rect(UiRect::new(region.x + 0.5, region.y + 0.5, region.w - 1.0, region.h - 1.0), palette.separator, 1.0);

    // Camera overlay box (design region 1920x1080; margin pixels scaled by region width).
    let margin = cfg.camera_margin as f32 * region.w / 1920.0;
    let cam_w = (region.w * cfg.camera_width_percent as f32 / 100.0).max(8.0);
    let circle = cfg.camera_shape == 1;
    let cam_h = if circle { cam_w } else { cam_w * 9.0 / 16.0 };
    let (cx, cy) = match cfg.camera_position {
        0 => (region.x + margin, region.y + margin),
        1 => (region.right() - margin - cam_w, region.y + margin),
        2 => (region.x + margin, region.bottom() - margin - cam_h),
        _ => (region.right() - margin - cam_w, region.bottom() - margin - cam_h),
    };
    let fill = palette.accent_start.fade(0.28);
    let edge = palette.accent_start;
    if circle {
        p.fill_ellipse(cx + cam_w / 2.0, cy + cam_h / 2.0, cam_w / 2.0, cam_h / 2.0, fill);
        p.stroke_ellipse(cx + cam_w / 2.0, cy + cam_h / 2.0, cam_w / 2.0 - 0.5, cam_h / 2.0 - 0.5, edge, 1.5);
    } else {
        p.fill_round_rect(UiRect::new(cx, cy, cam_w, cam_h), 3.0, fill);
        p.stroke_round_rect(UiRect::new(cx + 0.5, cy + 0.5, cam_w - 1.0, cam_h - 1.0), 2.5, edge, 1.5);
    }
}
