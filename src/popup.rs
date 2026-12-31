// Small layered popup menu used for the setup bar's start-delay menu and combo boxes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture;
use crate::gfx::{Color, Gfx, IconDef, Layer, Paint, TextSpec, UiRect};
use crate::icons_gen as ic;
use crate::theme;

const CLASS_POPUP: PCWSTR = w!("WinRecPopupV1");
static CLASS_READY: AtomicBool = AtomicBool::new(false);
const ITEM_H: f32 = 32.0;
const PAD: f32 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuStyle {
    /// Context menu (start delay): menu background.
    Menu,
    /// ComboBox drop-down: popup background with a thin border.
    Dropdown,
}

struct PopupState {
    gfx: Gfx,
    hwnd: HWND,
    layer: Option<Layer>,
    items: Vec<(String, bool)>,
    hover: Option<usize>,
    pressed: Option<usize>,
    scale: f32,
    w_dip: f32,
    h_dip: f32,
    dark: bool,
    style: MenuStyle,
    x_px: i32,
    y_px: i32,
    result: Option<usize>,
    done: bool,
}

impl PopupState {
    fn paint(&mut self) {
        let palette = if self.dark { theme::dark() } else { theme::light() };
        let w = self.w_dip;
        let h = self.h_dip;
        let scale = self.scale;
        let gfx = &self.gfx;
        let items = self.items.clone();
        let hover = self.hover;
        let pressed = self.pressed;
        let style = self.style;
        let Some(layer) = self.layer.as_mut() else { return };
        let _ = layer.paint(gfx, w, h, scale, self.x_px, self.y_px, |p| {
            let bg = match style {
                MenuStyle::Menu => palette.bg_menu,
                MenuStyle::Dropdown => palette.bg_popup,
            };
            p.fill_round_rect(UiRect::new(0.0, 0.0, w, h), 4.0, bg);
            p.stroke_round_rect(UiRect::new(0.5, 0.5, w - 1.0, h - 1.0), 3.5, palette.control_border, 1.0);
            for (i, (label, checked)) in items.iter().enumerate() {
                let r = UiRect::new(PAD, PAD + i as f32 * ITEM_H, w - PAD * 2.0, ITEM_H);
                if hover == Some(i) {
                    let c = if pressed == Some(i) { palette.control_bg } else { palette.control_hover };
                    p.fill_round_rect(r, 4.0, c);
                }
                // Check / radio indicator column.
                let (tw, _) = p.gfx.measure(label, &TextSpec::ui(13.0), 10000.0);
                let _ = tw;
                let icon_x = r.x + 8.0;
                if *checked {
                    p.icon(&ic::CHECK, icon_x, r.y + (ITEM_H - 14.0) / 2.0, 14.0, palette.text, Some(bg));
                }
                p.text(
                    label,
                    UiRect::new(r.x + 32.0, r.y, r.w - 38.0, ITEM_H),
                    TextSpec::ui(13.0),
                    palette.text,
                );
            }
        });
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if x < PAD || x > self.w_dip - PAD || y < PAD {
            return None;
        }
        let idx = ((y - PAD) / ITEM_H) as usize;
        if idx < self.items.len() && y < PAD + (idx as f32 + 1.0) * ITEM_H {
            Some(idx)
        } else {
            None
        }
    }
}

const WM_ITEM_SELECTED: u32 = WM_APP + 5;

/// Shows a popup menu anchored at physical pixel (x, y) (top-left of the popup).
/// Returns the chosen item index. `owner` must stay alive; focus is restored afterwards.
pub fn show(
    owner: HWND,
    x_px: i32,
    y_px: i32,
    min_w_dip: f32,
    items: &[(String, bool)],
    dark: bool,
    style: MenuStyle,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let gfx = match Gfx::new() {
        Ok(g) => g,
        Err(_) => return None,
    };
    let scale = unsafe {
        let d = GetDpiForWindow(owner);
        if d > 0 { d as f32 / 96.0 } else { 1.0 }
    };
    // Measure labels for width (use a temporary measurement: DWrite via Gfx directly).
    let spec = TextSpec::ui(13.0);
    let mut max_tw = 0.0f32;
    for (label, _) in items {
        let (tw, _) = gfx.measure(label, &spec, 10000.0);
        max_tw = max_tw.max(tw);
    }
    let w_dip = (max_tw + 32.0 + 30.0 + PAD * 2.0).max(min_w_dip);
    let h_dip = PAD * 2.0 + items.len() as f32 * ITEM_H;
    let w_px = (w_dip * scale).ceil() as i32;
    let h_px = (h_dip * scale).ceil() as i32;

    // Clamp to the monitor work area at the anchor; flip above if needed.
    let mut fx = x_px;
    let mut fy = y_px;
    let work = capture::monitor_work_area_for_rect(crate::capture::Rect { x: x_px, y: y_px, w: 1, h: 1 });
    if let Some(work) = work {
        if fx + w_px > work.x + work.w {
            fx = (work.x + work.w - w_px).max(work.x);
        }
        if fx < work.x {
            fx = work.x;
        }
        if fy + h_px > work.y + work.h {
            fy = (y_px - h_px - (ITEM_H * scale) as i32).max(work.y);
        }
        if fy < work.y {
            fy = work.y;
        }
    }

    let mut state = Box::new(PopupState {
        gfx,
        hwnd: HWND::default(),
        layer: None,
        items: items.to_vec(),
        hover: None,
        pressed: None,
        scale,
        w_dip,
        h_dip,
        dark,
        style,
        x_px: fx,
        y_px: fy,
        result: None,
        done: false,
    });

    unsafe {
        if !CLASS_READY.swap(true, Ordering::SeqCst) {
            let hinst = GetModuleHandleW(None).unwrap_or(HMODULE(std::ptr::null_mut()));
            let mut wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(popup_proc),
                hInstance: HINSTANCE(hinst.0),
                lpszClassName: CLASS_POPUP,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
            let _ = &mut wc;
        }
        let hinst = crate::ui::module_instance();
        let ptr = (&mut *state) as *mut PopupState;
        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS_POPUP,
            w!(""),
            WS_POPUP,
            fx,
            fy,
            w_px,
            h_px,
            None,
            None,
            Some(hinst),
            Some(ptr as *const core::ffi::c_void),
        ) {
            Ok(h) => h,
            Err(_) => return None,
        };
        state.hwnd = hwnd;
        state.layer = Layer::new(&state.gfx, hwnd, scale).ok();
        state.paint();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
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
        std::thread::sleep(Duration::from_millis(2));
    }
    let result = state.result;
    let hwnd = state.hwnd;
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    drop(state);
    unsafe {
        let _ = SetForegroundWindow(owner);
    }
    result
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let state = || -> Option<&'static mut PopupState> {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
        if p.is_null() { None } else { Some(&mut *p) }
    };
    match msg {
        WM_NCCREATE => {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEMOVE => {
            if let Some(st) = state() {
                let (cx, cy) = crate::ui::cursor_pos();
                let x = (cx - st.x_px) as f32 / st.scale;
                let y = (cy - st.y_px) as f32 / st.scale;
                let h = st.hit(x, y);
                if h != st.hover {
                    st.hover = h;
                    st.paint();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(st) = state() {
                let x = crate::ui::loword(lp) as f32 / st.scale;
                let y = crate::ui::hiword(lp) as f32 / st.scale;
                st.pressed = st.hit(x, y);
                st.paint();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(st) = state() {
                let x = crate::ui::loword(lp) as f32 / st.scale;
                let y = crate::ui::hiword(lp) as f32 / st.scale;
                let up = st.hit(x, y);
                if up.is_some() && up == st.pressed {
                    st.result = up;
                    st.pressed = None;
                    st.done = true;
                } else {
                    st.pressed = None;
                    st.paint();
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(st) = state() {
                let vk = wp.0 as u16;
                if vk == VK_ESCAPE.0 {
                    st.done = true;
                } else if vk == VK_RETURN.0 {
                    if let Some(h) = st.hover {
                        st.result = Some(h);
                        st.done = true;
                    }
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wp.0 & 0xffff) == WA_INACTIVE as usize {
                if let Some(st) = state() {
                    st.done = true;
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(st) = state() {
                st.done = true;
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
