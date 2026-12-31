// Camera enumeration + capture (Media Foundation Source Reader) and overlay compositing.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use windows::core::{GUID, Interface};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

use crate::capture::Rect;
use crate::log_line;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct CameraFrame {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

pub fn enumerate() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
            return out;
        }
        if let Ok(actives) = enum_activates() {
            for a in actives {
                let id = get_attr_string(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
                    .or_else(|| get_attr_string(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_CATEGORY))
                    .unwrap_or_default();
                let name = get_attr_string(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_else(|| "Camera".to_string());
                if !id.is_empty() {
                    out.push((id, name));
                }
            }
        }
        let _ = MFShutdown();
    }
    out.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    out
}

unsafe fn enum_activates() -> Result<Vec<IMFActivate>> {
    let mut attrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.ok_or("MFCreateAttributes null")?;
    attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
    let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count: u32 = 0;
    MFEnumDeviceSources(&attrs, &mut ptr, &mut count)?;
    let mut out = Vec::new();
    if !ptr.is_null() {
        for i in 0..count as usize {
            if let Some(a) = (*ptr.add(i)).clone() {
                out.push(a);
            }
        }
        CoTaskMemFree(Some(ptr as *const c_void));
    }
    Ok(out)
}

unsafe fn get_attr_string(obj: &IMFActivate, key: &GUID) -> Option<String> {
    let mut pw = windows::core::PWSTR::null();
    let mut len: u32 = 0;
    if obj.GetAllocatedString(key, &mut pw, &mut len).is_err() || pw.is_null() {
        return None;
    }
    let s = pw.to_string().ok();
    CoTaskMemFree(Some(pw.0 as *const c_void));
    s
}

pub struct CameraFeed {
    stop: Arc<AtomicBool>,
    pub latest: Arc<Mutex<Option<CameraFrame>>>,
    handle: Option<JoinHandle<()>>,
}

impl CameraFeed {
    pub fn start(device_id: &str, resolution: u32, fps: u32) -> Result<Self> {
        let (w, h) = match resolution {
            0 => (640u32, 480u32),
            2 => (1920u32, 1080u32),
            _ => (1280u32, 720u32),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let latest: Arc<Mutex<Option<CameraFrame>>> = Arc::new(Mutex::new(None));
        let latest2 = latest.clone();
        let stop2 = stop.clone();
        let device = device_id.to_string();
        let handle = thread::Builder::new().name("camera".into()).spawn(move || {
            if let Err(e) = camera_worker(&device, w, h, fps.max(1), latest2, stop2.clone()) {
                log_line(format!("camera: init/read failed: {e}"));
            }
        })?;
        Ok(Self { stop, latest, handle: Some(handle) })
    }
}

impl Drop for CameraFeed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

unsafe fn init_mf_thread() {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
}

fn camera_worker(device_id: &str, want_w: u32, want_h: u32, fps: u32, latest: Arc<Mutex<Option<CameraFrame>>>, stop: Arc<AtomicBool>) -> Result<()> {
    unsafe {
        init_mf_thread();
        let actives = enum_activates()?;
        let mut chosen: Option<IMFActivate> = None;
        for a in &actives {
            let id = get_attr_string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK).unwrap_or_default();
            if device_id.is_empty() || id.eq_ignore_ascii_case(device_id) {
                chosen = Some(a.clone());
                break;
            }
        }
        let act = chosen.ok_or("camera not found")?;
        let name = get_attr_string(&act, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_else(|| "Camera".into());
        let source: IMFMediaSource = act.ActivateObject()?;
        let mut sattrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut sattrs, 2)?;
        let sattrs = sattrs.ok_or("MFCreateAttributes null")?;
        let _ = sattrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
        let reader: IMFSourceReader = MFCreateSourceReaderFromMediaSource(&source, &sattrs)?;
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
        let _ = reader.SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true);

        let mut current_subtype = GUID::zeroed();
        let mut cur_w = 0u32;
        let mut cur_h = 0u32;
        for subtype in [MFVideoFormat_NV12, MFVideoFormat_YUY2, MFVideoFormat_RGB32] {
            if let Ok(t) = MFCreateMediaType() {
                let _ = t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
                let _ = t.SetGUID(&MF_MT_SUBTYPE, &subtype);
                let _ = t.SetUINT64(&MF_MT_FRAME_SIZE, ((want_w as u64) << 32) | want_h as u64);
                let _ = t.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1);
                let _ = t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, ((1u64) << 32) | 1);
                if reader.SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &t).is_ok() {
                    if let Ok(cur) = reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32) {
                        current_subtype = cur.GetGUID(&MF_MT_SUBTYPE).unwrap_or(subtype);
                        let fs = cur.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(((want_w as u64) << 32) | want_h as u64);
                        cur_w = (fs >> 32) as u32;
                        cur_h = (fs & 0xffff_ffff) as u32;
                        break;
                    }
                }
            }
        }
        if cur_w == 0 || cur_h == 0 {
            return Err("camera did not provide a supported capture mode (NV12/YUY2/RGB32)".into());
        }
        log_line(format!("camera: opened name={name} id={} {}x{} fps={} subtype={:08X?}", if device_id.is_empty() { "<default>" } else { device_id }, cur_w, cur_h, fps, current_subtype.data1));
        let mut last_sample: Option<(std::time::Instant, u64)> = None;
        let mut frames: u64 = 0;
        while !stop.load(Ordering::Relaxed) {
            let mut flags: u32 = 0;
            let mut ts: i64 = 0;
            let mut sample: Option<IMFSample> = None;
            if let Err(e) = reader.ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                None,
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample),
            ) {
                log_line(format!("camera: ReadSample failed: {e}"));
                break;
            }
            if (flags as i32 & MF_SOURCE_READERF_ENDOFSTREAM.0) != 0 {
                break;
            }
            if (flags as i32 & MF_SOURCE_READERF_ERROR.0) != 0 {
                log_line("camera: stream error");
                break;
            }
            if let Some(sample) = sample {
                if let Some(buf) = sample.ConvertToContiguousBuffer().ok().or_else(|| sample.GetBufferByIndex(0).ok()) {
                    if let Ok(frame) = convert_sample(&buf, cur_w, cur_h, &current_subtype) {
                        if let Ok(mut slot) = latest.lock() {
                            *slot = Some(frame);
                        }
                        frames += 1;
                        let _ = last_sample.replace((std::time::Instant::now(), frames));
                    }
                    // IMFMediaBuffer from GetBufferByIndex must be released; COM handles it.
                }
            }
            let _ = ts;
        }
        let _ = reader.Flush(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32);
        log_line(format!("camera: stopped frames={frames}"));
    }
    Ok(())
}

unsafe fn lock_buffer(buf: &IMFMediaBuffer) -> Option<(*mut u8, usize, bool, i32)> {
    // Try IMF2DBuffer first (gives pitch), else fall back to contiguous Lock.
    if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
        let mut scan: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        if buf2d.Lock2D(&mut scan, &mut pitch).is_ok() {
            let len = buf.GetCurrentLength().unwrap_or(0) as usize;
            return Some((scan, len, true, pitch));
        }
    }
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len: u32 = 0;
    let mut cur_len: u32 = 0;
    if buf.Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len)).is_ok() {
        return Some((ptr, cur_len as usize, false, 0));
    }
    None
}

unsafe fn unlock_buffer(buf: &IMFMediaBuffer, is_2d: bool) {
    if is_2d {
        if let Ok(b) = buf.cast::<IMF2DBuffer>() {
            let _ = b.Unlock2D();
            return;
        }
    }
    let _ = buf.Unlock();
}

fn convert_sample(buf: &IMFMediaBuffer, w: u32, h: u32, subtype: &GUID) -> Result<CameraFrame> {
    unsafe {
        let Some((ptr, len, is_2d, pitch)) = lock_buffer(buf) else {
            return Err("camera: lock buffer failed".into());
        };
        let res = std::panic::catch_unwind(|| {
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            if *subtype == MFVideoFormat_NV12 {
                convert_nv12(ptr, len, w, h, if is_2d { pitch } else { w as i32 }, &mut bgra);
            } else if *subtype == MFVideoFormat_YUY2 {
                convert_yuy2(ptr, len, w, h, if is_2d { pitch } else { (w * 2) as i32 }, &mut bgra);
            } else {
                convert_rgb32(ptr, len, w, h, if is_2d { pitch } else { (w * 4) as i32 }, &mut bgra);
            }
            bgra
        });
        unlock_buffer(buf, is_2d);
        match res {
            Ok(bgra) => Ok(CameraFrame { w, h, bgra }),
            Err(_) => Err("camera: conversion failed".into()),
        }
    }
}

fn read_u8(ptr: *const u8, len: usize, off: isize) -> u8 {
    if off >= 0 && (off as usize) < len {
        unsafe { *ptr.offset(off) }
    } else {
        0
    }
}

fn clamp_u8(v: f32) -> u8 {
    v.clamp(0.0, 255.0) as u8
}

fn convert_nv12(base: *const u8, len: usize, w: u32, h: u32, pitch: i32, out: &mut [u8]) {
    let wp = w as isize;
    let hp = h as isize;
    let stride = pitch.abs() as isize;
    let uv_base = base as isize + stride * hp;
    let _ = base;
    for y in 0..hp {
        for x in 0..wp {
            let yv = read_u8(base, len, y * stride + x) as f32;
            let cxi = x & !1;
            let cyi = y & !1;
            let u = read_u8(base, len, (uv_base - base as isize) + cyi * stride + cxi) as f32;
            let v = read_u8(base, len, (uv_base - base as isize) + cyi * stride + cxi + 1) as f32;
            let yy = (yv - 16.0) * 1.164383;
            let uu = u - 128.0;
            let vv = v - 128.0;
            let r = yy + 1.792741 * vv;
            let g = yy - 0.213249 * uu - 0.532909 * vv;
            let b = yy + 2.112402 * uu;
            let o = ((y * wp + x) * 4) as usize;
            out[o] = clamp_u8(b);
            out[o + 1] = clamp_u8(g);
            out[o + 2] = clamp_u8(r);
            out[o + 3] = 255;
        }
    }
}

fn convert_yuy2(base: *const u8, len: usize, w: u32, h: u32, pitch: i32, out: &mut [u8]) {
    let wp = w as isize;
    let hp = h as isize;
    let stride = pitch.abs() as isize;
    for y in 0..hp {
        let mut x = 0isize;
        while x + 1 < wp {
            let off = y * stride + x * 2;
            let y0 = read_u8(base, len, off) as f32;
            let u = read_u8(base, len, off + 1) as f32 - 128.0;
            let y1 = read_u8(base, len, off + 2) as f32;
            let v = read_u8(base, len, off + 3) as f32 - 128.0;
            for (k, yv) in [y0, y1].iter().enumerate() {
                let yy = (yv - 16.0) * 1.164383;
                let r = yy + 1.792741 * v;
                let g = yy - 0.213249 * u - 0.532909 * v;
                let b = yy + 2.112402 * u;
                let o = ((y * wp + x + k as isize) * 4) as usize;
                if o + 3 < out.len() {
                    out[o] = clamp_u8(b);
                    out[o + 1] = clamp_u8(g);
                    out[o + 2] = clamp_u8(r);
                    out[o + 3] = 255;
                }
            }
            x += 2;
        }
    }
}

fn convert_rgb32(base: *const u8, len: usize, w: u32, h: u32, pitch: i32, out: &mut [u8]) {
    let wp = w as isize;
    let hp = h as isize;
    let stride = pitch.abs() as isize;
    for y in 0..hp {
        // Negative pitch means the first scanline in memory is the bottom row.
        let src_row = if pitch < 0 { hp - 1 - y } else { y };
        for x in 0..wp {
            let so = src_row * stride + x * 4;
            let o = ((y * wp + x) * 4) as usize;
            out[o] = read_u8(base, len, so);
            out[o + 1] = read_u8(base, len, so + 1);
            out[o + 2] = read_u8(base, len, so + 2);
            out[o + 3] = 255;
        }
    }
}

/// Composites the latest camera frame into a BGRA recording frame (top-down).
pub fn composite(frame: &mut [u8], frame_w: u32, frame_h: u32, cfg: &crate::Config, cam: &CameraFrame, region: Rect) {
    if cam.w == 0 || cam.h == 0 {
        return;
    }
    let region_w = region.w.max(1);
    let region_h = region.h.max(1);
    let dest_w = ((region_w as f64 * cfg.camera_width_percent.clamp(5, 50) as f64 / 100.0).round() as i32).max(2);
    let aspect = cam.w as f64 / cam.h as f64;
    let dest_h = ((dest_w as f64 / aspect).round() as i32).max(2);
    let margin = cfg.camera_margin as i32;
    let (rx, ry) = match cfg.camera_position {
        0 => (margin, margin),
        1 => (region_w - margin - dest_w, margin),
        2 => (margin, region_h - margin - dest_h),
        _ => (region_w - margin - dest_w, region_h - margin - dest_h),
    };
    let clip = |v: i32, max: i32| v.clamp(0, max);
    let x0 = rx;
    let y0 = ry;
    let circle = cfg.camera_shape == 1;
    let cx = dest_w as f64 / 2.0;
    let cy = dest_h as f64 / 2.0;
    let radii = (dest_w as f64 / 2.0).max(dest_h as f64 / 2.0);
    let _ = region_h;
    for oy in 0..dest_h {
        let fy = (oy as i32 + y0).clamp(0, frame_h as i32 - 1) as u32;
        let sy = ((oy as f64 + 0.5) * cam.h as f64 / dest_h as f64) as u32;
        let sy = sy.min(cam.h - 1);
        for ox in 0..dest_w {
            if circle {
                let dx = ox as f64 + 0.5 - dest_w as f64 / 2.0;
                let dy = oy as f64 + 0.5 - dest_h as f64 / 2.0;
                let rr = (dest_w.min(dest_h) as f64) / 2.0;
                if dx * dx + dy * dy > rr * rr {
                    continue;
                }
            }
            let fx = (ox as i32 + x0).clamp(0, frame_w as i32 - 1) as u32;
            let _ = clip;
            let sx = ((ox as f64 + 0.5) * cam.w as f64 / dest_w as f64) as u32;
            let sx = sx.min(cam.w - 1);
            let so = ((sy * cam.w + sx) * 4) as usize;
            let fo = ((fy * frame_w + fx) * 4) as usize;
            if so + 3 < cam.bgra.len() && fo + 3 < frame.len() {
                frame[fo] = cam.bgra[so];
                frame[fo + 1] = cam.bgra[so + 1];
                frame[fo + 2] = cam.bgra[so + 2];
            }
        }
    }
    let _ = radii;
}
