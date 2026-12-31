// Direct2D / DirectWrite rendering helpers (Direct2D 1.0 + DWrite, built into Windows 10+).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

use crate::log_line;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn hex(rgb: u32) -> Self {
        Self::rgba(
            ((rgb >> 16) & 0xff) as f32 / 255.0,
            ((rgb >> 8) & 0xff) as f32 / 255.0,
            (rgb & 0xff) as f32 / 255.0,
            1.0,
        )
    }
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }
    pub const fn argb(argb: u32) -> Self {
        Self::rgba(
            ((argb >> 16) & 0xff) as f32 / 255.0,
            ((argb >> 8) & 0xff) as f32 / 255.0,
            (argb & 0xff) as f32 / 255.0,
            ((argb >> 24) & 0xff) as f32 / 255.0,
        )
    }
    pub fn with_a(self, a: f32) -> Self {
        Self { a, ..self }
    }
    pub fn fade(self, opacity: f32) -> Self {
        Self { a: self.a * opacity, ..self }
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.r, g: self.g, b: self.b, a: self.a }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl UiRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, (self.w - dx * 2.0).max(0.0), (self.h - dy * 2.0).max(0.0))
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

// ---------------------------------------------------------------------------
// Icon data (generated)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub enum Cmd {
    M(f32, f32),
    L(f32, f32),
    Z,
}

#[allow(non_snake_case)]
pub const fn M(x: f32, y: f32) -> Cmd {
    Cmd::M(x, y)
}
#[allow(non_snake_case)]
pub const fn L(x: f32, y: f32) -> Cmd {
    Cmd::L(x, y)
}
pub const Z: Cmd = Cmd::Z;

pub struct IconDef {
    pub prims: &'static [(&'static [Cmd], bool, bool, f32)],
    pub slash: bool,
}

struct CachedPrim {
    geometry: ID2D1PathGeometry,
    fill: bool,
    stroke: bool,
    stroke_width: f32,
}

// ---------------------------------------------------------------------------
// Text specification
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Font {
    Ui,
    Mono,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VAlign {
    Top,
    Center,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
pub struct TextSpec {
    pub font: Font,
    pub size: f32,
    pub weight: u32,
    pub align: Align,
    pub valign: VAlign,
    pub wrap: bool,
}

impl TextSpec {
    pub fn ui(size: f32) -> Self {
        Self { font: Font::Ui, size, weight: 400, align: Align::Left, valign: VAlign::Center, wrap: false }
    }
    pub fn semi(size: f32) -> Self {
        Self { weight: 600, ..Self::ui(size) }
    }
    pub fn bold(size: f32) -> Self {
        Self { weight: 700, ..Self::ui(size) }
    }
    pub fn mono(size: f32) -> Self {
        Self { font: Font::Mono, ..Self::ui(size) }
    }
    pub fn align(mut self, a: Align) -> Self {
        self.align = a;
        self
    }
    pub fn valign(mut self, v: VAlign) -> Self {
        self.valign = v;
        self
    }
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }
    pub fn weight(mut self, w: u32) -> Self {
        self.weight = w;
        self
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FormatKey {
    font: Font,
    size_x100: u32,
    weight: u32,
    align: u8,
    valign: u8,
    wrap: bool,
}

// ---------------------------------------------------------------------------
// Gfx: shared factories and caches
// ---------------------------------------------------------------------------

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    icons: RefCell<HashMap<usize, Vec<CachedPrim>>>,
    formats: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
    stroke_round: ID2D1StrokeStyle,
    mono_name: Vec<u16>,
}

impl Gfx {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory: {e}"))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory: {e}"))?;
            let sp = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let stroke_round = d2d
                .CreateStrokeStyle(&sp, None)
                .map_err(|e| format!("CreateStrokeStyle: {e}"))?;

            // Prefer Cascadia Mono when installed (ShareX font list: Cascadia Mono, Consolas).
            let mut mono_name: Vec<u16> = "Cascadia Mono".encode_utf16().collect();
            let has_cascadia = system_has_family(&dwrite, &mono_name);
            if !has_cascadia {
                mono_name = "Consolas".encode_utf16().collect();
            }
            mono_name.push(0);

            Ok(Self {
                d2d,
                dwrite,
                icons: RefCell::new(HashMap::new()),
                formats: RefCell::new(HashMap::new()),
                stroke_round,
                mono_name,
            })
        }
    }

    pub fn dc_target(&self, scale: f32) -> Result<ID2D1DCRenderTarget, String> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            self.d2d
                .CreateDCRenderTarget(&props)
                .map_err(|e| format!("CreateDCRenderTarget: {e}"))
        }
    }

    pub fn hwnd_target(
        &self,
        hwnd: HWND,
        w_px: u32,
        h_px: u32,
        scale: f32,
    ) -> Result<ID2D1HwndRenderTarget, String> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width: w_px.max(1), height: h_px.max(1) },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            self.d2d
                .CreateHwndRenderTarget(&props, &hwnd_props)
                .map_err(|e| format!("CreateHwndRenderTarget: {e}"))
        }
    }

    fn icon_prims(&self, def: &'static IconDef) -> Vec<CachedPrim> {
        let key = def as *const IconDef as usize;
        if let Some(v) = self.icons.borrow().get(&key) {
            return v.iter().map(|p| CachedPrim {
                geometry: p.geometry.clone(),
                fill: p.fill,
                stroke: p.stroke,
                stroke_width: p.stroke_width,
            }).collect();
        }
        let mut out = Vec::new();
        for (cmds, fill, stroke, sw) in def.prims {
            if let Ok(g) = build_geometry(&self.d2d, cmds) {
                out.push(CachedPrim { geometry: g, fill: *fill, stroke: *stroke, stroke_width: *sw });
            }
        }
        self.icons.borrow_mut().insert(key, out.iter().map(|p| CachedPrim {
            geometry: p.geometry.clone(),
            fill: p.fill,
            stroke: p.stroke,
            stroke_width: p.stroke_width,
        }).collect());
        out
    }

    fn stroke_style(&self) -> &ID2D1StrokeStyle {
        &self.stroke_round
    }

    fn text_format(&self, spec: &TextSpec, family_wide: &[u16]) -> Option<IDWriteTextFormat> {
        let key = FormatKey {
            font: spec.font,
            size_x100: (spec.size * 100.0).round() as u32,
            weight: spec.weight,
            align: match spec.align { Align::Left => 0, Align::Center => 1, Align::Right => 2 },
            valign: match spec.valign { VAlign::Top => 0, VAlign::Center => 1, VAlign::Bottom => 2 },
            wrap: spec.wrap,
        };
        if let Some(f) = self.formats.borrow().get(&key) {
            return Some(f.clone());
        }
        unsafe {
            let fmt: IDWriteTextFormat = self
                .dwrite
                .CreateTextFormat(
                    PCWSTR(family_wide.as_ptr()),
                    None,
                    DWRITE_FONT_WEIGHT(spec.weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    spec.size,
                    w!("en-us"),
                )
                .ok()?;
            let _ = fmt.SetTextAlignment(match spec.align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(match spec.valign {
                VAlign::Top => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                VAlign::Center => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                VAlign::Bottom => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
            });
            let _ = fmt.SetWordWrapping(if spec.wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            self.formats.borrow_mut().insert(key, fmt.clone());
            Some(fmt)
        }
    }

    fn family_ptr(&self, font: Font) -> Vec<u16> {
        let mut v: Vec<u16> = if font == Font::Mono {
            self.mono_name.clone()
        } else {
            let mut w: Vec<u16> = "Segoe UI".encode_utf16().collect();
            w.push(0);
            w
        };
        if v.last() != Some(&0) {
            v.push(0);
        }
        v
    }

    pub fn measure(&self, text: &str, spec: &TextSpec, max_w: f32) -> (f32, f32) {
        let family = self.family_ptr(spec.font);
        let Some(fmt) = self.text_format(spec, &family) else {
            return (0.0, spec.size * 1.33);
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let layout = match self.dwrite.CreateTextLayout(&wide, &fmt, max_w.max(1.0), 100000.0) {
                Ok(l) => l,
                Err(_) => return (0.0, spec.size * 1.33),
            };
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_ok() {
                (m.widthIncludingTrailingWhitespace.max(m.width), m.height)
            } else {
                (0.0, spec.size * 1.33)
            }
        }
    }
}

fn system_has_family(dwrite: &IDWriteFactory, name: &[u16]) -> bool {
    unsafe {
        let mut coll: Option<IDWriteFontCollection> = None;
        if dwrite.GetSystemFontCollection(&mut coll, false).is_err() {
            return false;
        }
        let Some(coll) = coll else { return false };
        let mut name_w = name.to_vec();
        name_w.push(0);
        let mut idx = 0u32;
        let mut exists = BOOL(0);
        let ok = coll.FindFamilyName(PCWSTR(name_w.as_ptr()), &mut idx, &mut exists).is_ok();
        ok && exists.as_bool()
    }
}

fn build_geometry(d2d: &ID2D1Factory, cmds: &[Cmd]) -> Result<ID2D1PathGeometry, String> {
    unsafe {
    let geo = d2d.CreatePathGeometry().map_err(|e| e.to_string())?;
    let sink = geo.Open().map_err(|e| e.to_string())?;
    let _ = sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
    let mut open = false;
    for c in cmds {
        match *c {
            Cmd::M(x, y) => {
                if open {
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                }
                sink.BeginFigure(Vector2 { X: x, Y: y }, D2D1_FIGURE_BEGIN_FILLED);
                open = true;
            }
            Cmd::L(x, y) => {
                if !open {
                    sink.BeginFigure(Vector2 { X: x, Y: y }, D2D1_FIGURE_BEGIN_FILLED);
                    open = true;
                } else {
                    sink.AddLine(Vector2 { X: x, Y: y });
                }
            }
            Cmd::Z => {
                if open {
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    open = false;
                }
            }
        }
    }
    if open {
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
    }
    sink.Close().map_err(|e| e.to_string())?;
    Ok(geo)
    }
}

// ---------------------------------------------------------------------------
// Paint: a render target + shared caches, coordinates in DIPs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Paint<'a> {
    pub rt: &'a ID2D1RenderTarget,
    pub gfx: &'a Gfx,
}

impl<'a> Paint<'a> {
    fn brush(&self, c: Color) -> Option<ID2D1SolidColorBrush> {
        unsafe {
            let col = c.d2d();
            self.rt.CreateSolidColorBrush(&col, None).ok()
        }
    }

    pub fn fill_rect(&self, r: UiRect, c: Color) {
        if c.a <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(c) {
            unsafe {
                let _ = self.rt.FillRectangle(&r.d2d(), &b);
            }
        }
    }

    pub fn stroke_rect(&self, r: UiRect, c: Color, width: f32) {
        if c.a <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(c) {
            unsafe {
                let _ = self.rt.DrawRectangle(&r.d2d(), &b, width, None);
            }
        }
    }

    pub fn fill_round_rect(&self, r: UiRect, radius: f32, c: Color) {
        if c.a <= 0.0 || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(c) {
            let rr = D2D1_ROUNDED_RECT {
                rect: r.d2d(),
                radiusX: radius.min(r.w / 2.0),
                radiusY: radius.min(r.h / 2.0),
            };
            unsafe {
                let _ = self.rt.FillRoundedRectangle(&rr, &b);
            }
        }
    }

    pub fn stroke_round_rect(&self, r: UiRect, radius: f32, c: Color, width: f32) {
        if c.a <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(c) {
            let rr = D2D1_ROUNDED_RECT {
                rect: r.d2d(),
                radiusX: radius.min(r.w / 2.0),
                radiusY: radius.min(r.h / 2.0),
            };
            unsafe {
                let _ = self.rt.DrawRoundedRectangle(&rr, &b, width, None);
            }
        }
    }

    pub fn fill_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: Color) {
        if let Some(b) = self.brush(c) {
            let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: rx, radiusY: ry };
            unsafe {
                let _ = self.rt.FillEllipse(&e, &b);
            }
        }
    }

    pub fn stroke_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, c: Color, width: f32) {
        if let Some(b) = self.brush(c) {
            let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: rx, radiusY: ry };
            unsafe {
                let _ = self.rt.DrawEllipse(&e, &b, width, None);
            }
        }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color, width: f32) {
        if let Some(b) = self.brush(c) {
            unsafe {
                let _ = self.rt.DrawLine(
                    Vector2 { X: x0, Y: y0 },
                    Vector2 { X: x1, Y: y1 },
                    &b,
                    width,
                    self.gfx.stroke_style(),
                );
            }
        }
    }

    pub fn dashed_rect(&self, r: UiRect, c: Color, width: f32, dashes: &[f32], offset: f32) {
        unsafe {
            let sp = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_FLAT,
                endCap: D2D1_CAP_STYLE_FLAT,
                dashCap: D2D1_CAP_STYLE_FLAT,
                lineJoin: D2D1_LINE_JOIN_MITER,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                dashOffset: offset,
            };
            if let Ok(style) = self.gfx.d2d.CreateStrokeStyle(&sp, Some(dashes)) {
                if let Some(b) = self.brush(c) {
                    let _ = self.rt.DrawRectangle(&r.d2d(), &b, width, &style);
                }
            }
        }
    }

    pub fn dashed_line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color, width: f32, dashes: &[f32], offset: f32) {
        unsafe {
            let sp = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_FLAT,
                endCap: D2D1_CAP_STYLE_FLAT,
                dashCap: D2D1_CAP_STYLE_FLAT,
                lineJoin: D2D1_LINE_JOIN_MITER,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                dashOffset: offset,
            };
            if let Ok(style) = self.gfx.d2d.CreateStrokeStyle(&sp, Some(dashes)) {
                if let Some(b) = self.brush(c) {
                    let _ = self.rt.DrawLine(
                        Vector2 { X: x0, Y: y0 },
                        Vector2 { X: x1, Y: y1 },
                        &b,
                        width,
                        &style,
                    );
                }
            }
        }
    }

    pub fn push_clip(&self, r: UiRect) {
        unsafe {
            let _ = self.rt.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn pop_clip(&self) {
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
    }

    pub fn text(&self, s: &str, r: UiRect, spec: TextSpec, c: Color) {
        if s.is_empty() || c.a <= 0.0 {
            return;
        }
        let family = self.gfx.family_ptr(spec.font);
        let Some(fmt) = self.gfx.text_format(&spec, &family) else { return };
        let Some(b) = self.brush(c) else { return };
        let wide: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let _ = self.rt.DrawText(&wide, &fmt, &r.d2d(), &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    pub fn text_width(&self, s: &str, spec: TextSpec) -> f32 {
        self.gfx.measure(s, &spec, 100000.0).0
    }

    pub fn icon(&self, def: &'static IconDef, x: f32, y: f32, size: f32, c: Color, cutout_bg: Option<Color>) {
        if c.a <= 0.0 {
            return;
        }
        let scale = size / 24.0;
        let prims = self.gfx.icon_prims(def);
        let xform = Matrix3x2 {
            M11: scale,
            M12: 0.0,
            M21: 0.0,
            M22: scale,
            M31: x,
            M32: y,
        };
        unsafe {
            let _ = self.rt.SetTransform(&xform);
            let Some(brush) = self.brush(c) else {
                let _ = self.rt.SetTransform(&Matrix3x2::identity());
                return;
            };
            for p in &prims {
                if p.fill {
                    let _ = self.rt.FillGeometry(&p.geometry, &brush, None);
                }
                if p.stroke {
                    let _ = self.rt.DrawGeometry(&p.geometry, &brush, p.stroke_width, self.gfx.stroke_style());
                }
            }
            if def.slash {
                // Masked "off" icons: cut a gap with the control background, then draw the slash.
                let bg = cutout_bg.unwrap_or(Color::hex(0x222222));
                if let Some(bb) = self.brush(bg) {
                    let a = Vector2 { X: 2.5, Y: 2.5 };
                    let b = Vector2 { X: 21.5, Y: 21.5 };
                    let _ = self.rt.DrawLine(a, b, &bb, 5.0, self.gfx.stroke_style());
                    let _ = self.rt.DrawLine(a, b, &brush, 2.0, self.gfx.stroke_style());
                }
            }
            let _ = self.rt.SetTransform(&Matrix3x2::identity());
        }
    }
}

// ---------------------------------------------------------------------------
// Layered window surface (software D2D DC target -> UpdateLayeredWindow)
// ---------------------------------------------------------------------------

pub struct Layer {
    pub hwnd: HWND,
    pub w_px: i32,
    pub h_px: i32,
    pub scale: f32,
    screen_dc: HDC,
    mem_dc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    rt: ID2D1DCRenderTarget,
}

impl Layer {
    pub fn new(gfx: &Gfx, hwnd: HWND, scale: f32) -> Result<Self, String> {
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
            let rt = gfx.dc_target(scale)?;
            Ok(Self {
                hwnd,
                w_px: 0,
                h_px: 0,
                scale,
                screen_dc,
                mem_dc,
                dib: HBITMAP(std::ptr::null_mut()),
                old: HGDIOBJ(std::ptr::null_mut()),
                rt,
            })
        }
    }

    fn recreate(&mut self, w_px: i32, h_px: i32, scale: f32) -> Result<(), String> {
        unsafe {
            if self.dib.0.is_null() == false {
                let _ = SelectObject(self.mem_dc, self.old);
                let _ = DeleteObject(HGDIOBJ(self.dib.0));
                self.dib = HBITMAP(std::ptr::null_mut());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w_px.max(1),
                    biHeight: -h_px.max(1),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: (w_px.max(1) * h_px.max(1) * 4) as u32,
                    ..Default::default()
                },
                bmiColors: [RGBQUAD::default(); 1],
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(self.mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection: {e}"))?;
            let old = SelectObject(self.mem_dc, HGDIOBJ(dib.0));
            let _ = self.rt.SetDpi(96.0 * scale, 96.0 * scale);
            let rc = RECT { left: 0, top: 0, right: w_px.max(1), bottom: h_px.max(1) };
            self.rt
                .BindDC(self.mem_dc, &rc)
                .map_err(|e| format!("BindDC: {e}"))?;
            self.dib = dib;
            self.old = old;
            self.w_px = w_px;
            self.h_px = h_px;
            self.scale = scale;
            Ok(())
        }
    }

    // w_dip/h_dip are in DIPs; pixel size is ceil(DIP * scale). Draws and presents at (x_px, y_px).
    pub fn paint(
        &mut self,
        gfx: &Gfx,
        w_dip: f32,
        h_dip: f32,
        scale: f32,
        x_px: i32,
        y_px: i32,
        draw: impl FnOnce(&Paint),
    ) -> Result<(), String> {
        let w_px = (w_dip * scale).ceil() as i32;
        let h_px = (h_dip * scale).ceil() as i32;
        if w_px != self.w_px || h_px != self.h_px || (scale - self.scale).abs() > 0.001 {
            self.recreate(w_px, h_px, scale)?;
        }
        unsafe {
            self.rt.BeginDraw();
            let clear = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
            let _ = self.rt.Clear(Some(&clear));
            let rt_base: &ID2D1RenderTarget = &self.rt;
            let paint = Paint { rt: rt_base, gfx };
            draw(&paint);
            let _ = self.rt.EndDraw(None, None);

            let mut pt_dst = POINT { x: x_px, y: y_px };
            let mut size = SIZE { cx: w_px, cy: h_px };
            let mut pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                self.hwnd,
                Some(self.screen_dc),
                Some(&mut pt_dst),
                Some(&mut size),
                Some(self.mem_dc),
                Some(&mut pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .map_err(|e| format!("UpdateLayeredWindow: {e}"))?;
        }
        Ok(())
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            if !self.dib.0.is_null() {
                let _ = SelectObject(self.mem_dc, self.old);
                let _ = DeleteObject(HGDIOBJ(self.dib.0));
            }
            let _ = DeleteDC(self.mem_dc);
            let _ = ReleaseDC(None, self.screen_dc);
        }
    }
}

// ---------------------------------------------------------------------------
// Bitmap helper
// ---------------------------------------------------------------------------

pub fn create_bgra_bitmap(rt: &ID2D1RenderTarget, w: u32, h: u32, data: &[u8]) -> Option<ID2D1Bitmap> {
    if data.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        rt.CreateBitmap(
            D2D_SIZE_U { width: w, height: h },
            Some(data.as_ptr() as *const c_void),
            w * 4,
            &props,
        )
        .ok()
    }
}

pub fn draw_bitmap(
    rt: &ID2D1RenderTarget,
    bmp: &ID2D1Bitmap,
    dst: UiRect,
    opacity: f32,
    src: Option<UiRect>,
    nearest: bool,
) {
    unsafe {
        let d = dst.d2d();
        let s = src.map(|s| s.d2d());
        let _ = rt.DrawBitmap(
            bmp,
            Some(&d),
            opacity,
            if nearest { D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_BITMAP_INTERPOLATION_MODE_LINEAR },
            s.as_ref().map(|r| r as *const D2D_RECT_F),
        );
    }
}

pub fn log_gfx_error(context: &str, e: impl std::fmt::Display) {
    log_line(format!("ui: {context}: {e}"));
}

// ---------------------------------------------------------------------------
// Non-layered window surface (D2D HWND render target). Used for recording bar/border
// because SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) is rejected on layered
// windows on Windows 10.
// ---------------------------------------------------------------------------

pub struct HwndSurface {
    pub hwnd: HWND,
    rt: ID2D1HwndRenderTarget,
    pub w_px: i32,
    pub h_px: i32,
    pub scale: f32,
}

impl HwndSurface {
    pub fn new(gfx: &Gfx, hwnd: HWND, w_px: i32, h_px: i32, scale: f32) -> Result<Self, String> {
        let w = w_px.max(1);
        let h = h_px.max(1);
        let rt = gfx.hwnd_target(hwnd, w as u32, h as u32, scale)?;
        Ok(Self { hwnd, rt, w_px: w, h_px: h, scale })
    }

    pub fn ensure(&mut self, gfx: &Gfx, w_px: i32, h_px: i32, scale: f32) {
        let w = w_px.max(1);
        let h = h_px.max(1);
        if (scale - self.scale).abs() > 0.001 {
            if let Ok(rt) = gfx.hwnd_target(self.hwnd, w as u32, h as u32, scale) {
                self.rt = rt;
                self.w_px = w;
                self.h_px = h;
                self.scale = scale;
            }
            return;
        }
        if w != self.w_px || h != self.h_px {
            unsafe {
                let _ = self.rt.Resize(&D2D_SIZE_U { width: w as u32, height: h as u32 });
            }
            self.w_px = w;
            self.h_px = h;
        }
    }

    pub fn paint(&self, gfx: &Gfx, clear: Color, draw: impl FnOnce(&Paint)) {
        unsafe {
            let _ = self.rt.BeginDraw();
            let c = D2D1_COLOR_F { r: clear.r, g: clear.g, b: clear.b, a: 1.0 };
            let _ = self.rt.Clear(Some(&c));
            let base: &ID2D1RenderTarget = &self.rt;
            let p = Paint { rt: base, gfx };
            draw(&p);
            let _ = self.rt.EndDraw(None, None);
        }
    }
}
