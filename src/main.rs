#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod camera;
mod capture;
mod devices;
mod encoder;
mod gfx;
mod highlighter;
mod icons_gen;
mod nv12;
mod picker;
mod popup;
mod recordbar;
mod recorder;
mod setupbar;
mod theme;
mod tip;
mod ui;

use std::ffi::OsString;
use std::fs::{create_dir_all, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use audio::AudioSource;
use capture::{CaptureMode, Rect};
use recorder::Recorder;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, OpenMutexW, ResetEvent, SetEvent,
    WaitForSingleObject, EVENT_MODIFY_STATE, SYNCHRONIZATION_ACCESS_RIGHTS,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub enum MediaMsg {
    Video { data: Vec<u8>, pts: i64, dur: i64 },
    Audio { data: Vec<u8>, frames: u32 },
}

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn log_line(msg: impl AsRef<str>) {
    let line = format!("{} {}\n", timestamp_ms(), msg.as_ref());
    if let Some(path) = LOG_PATH.get() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
    if cfg!(debug_assertions) {
        eprint!("{}", line);
    }
}

fn timestamp_ms() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

fn timestamp_name() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

const MUTEX_NAME: PCWSTR = w!("Local\\winrec_mutex_v2");
const STOP_NAME: PCWSTR = w!("Local\\winrec_stop_v2");
const TOGGLE_NAME: PCWSTR = w!("Local\\winrec_toggle_v2");
const ABORT_NAME: PCWSTR = w!("Local\\winrec_abort_v2");
const PAUSE_NAME: PCWSTR = w!("Local\\winrec_pause_v2");
const SYNCHRONIZE: SYNCHRONIZATION_ACCESS_RIGHTS = SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000);

pub struct Session {
    _mutex: HANDLE,
    pub stop_event: HANDLE,
    pub toggle_event: HANDLE,
    pub abort_event: HANDLE,
    pub pause_event: HANDLE,
}

impl Session {
    fn begin() -> Result<Option<Self>> {
        unsafe {
            let stop_event = match CreateEventW(None, true, false, STOP_NAME) {
                Ok(h) => h,
                Err(e) => return Err(e.into()),
            };
            let toggle_event = match CreateEventW(None, true, false, TOGGLE_NAME) {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(stop_event);
                    return Err(e.into());
                }
            };
            let abort_event = match CreateEventW(None, true, false, ABORT_NAME) {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(stop_event);
                    let _ = CloseHandle(toggle_event);
                    return Err(e.into());
                }
            };
            let pause_event = match CreateEventW(None, true, false, PAUSE_NAME) {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(stop_event);
                    let _ = CloseHandle(toggle_event);
                    let _ = CloseHandle(abort_event);
                    return Err(e.into());
                }
            };
            SetLastError(WIN32_ERROR(0));
            let mutex = match CreateMutexW(None, false, MUTEX_NAME) {
                Ok(m) => m,
                Err(e) => {
                    let _ = CloseHandle(stop_event);
                    let _ = CloseHandle(toggle_event);
                    let _ = CloseHandle(abort_event);
                    let _ = CloseHandle(pause_event);
                    return Err(e.into());
                }
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(mutex);
                let _ = CloseHandle(stop_event);
                let _ = CloseHandle(toggle_event);
                let _ = CloseHandle(abort_event);
                let _ = CloseHandle(pause_event);
                return Ok(None);
            }
            Ok(Some(Self {
                _mutex: mutex,
                stop_event,
                toggle_event,
                abort_event,
                pause_event,
            }))
        }
    }

    pub fn reset_events(&self) {
        unsafe {
            let _ = ResetEvent(self.stop_event);
            let _ = ResetEvent(self.toggle_event);
            let _ = ResetEvent(self.abort_event);
            let _ = ResetEvent(self.pause_event);
        }
    }

    pub fn record_events(&self) -> recordbar::EventHandles {
        recordbar::EventHandles {
            stop: self.stop_event,
            toggle: self.toggle_event,
            abort: self.abort_event,
            pause: self.pause_event,
        }
    }

    fn any_signaled(&self) -> bool {
        unsafe {
            WaitForSingleObject(self.stop_event, 0) == WAIT_OBJECT_0
                || WaitForSingleObject(self.toggle_event, 0) == WAIT_OBJECT_0
                || WaitForSingleObject(self.abort_event, 0) == WAIT_OBJECT_0
                || WaitForSingleObject(self.pause_event, 0) == WAIT_OBJECT_0
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.pause_event);
            let _ = CloseHandle(self.abort_event);
            let _ = CloseHandle(self.toggle_event);
            let _ = CloseHandle(self.stop_event);
            let _ = CloseHandle(self._mutex);
        }
    }
}

fn is_active() -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZE, false, MUTEX_NAME) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

fn signal_event(name: PCWSTR) -> bool {
    unsafe {
        match OpenEventW(EVENT_MODIFY_STATE, false, name) {
            Ok(h) => {
                let r = SetEvent(h).is_ok();
                let _ = CloseHandle(h);
                r
            }
            Err(_) => false,
        }
    }
}

fn signal_retrying(name: PCWSTR) -> bool {
    for _ in 0..50 {
        if signal_event(name) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

#[derive(Clone, Debug)]
pub struct Config {
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub audio: AudioSource,
    pub output_dir: PathBuf,
    pub cursor: bool,
    pub full_monitor_cursor: bool,
    pub capture_mode: CaptureMode,
    pub debug_ui_capture: bool,
    pub show_timer: bool,
    pub show_labels: bool,
    pub ask_confirm_abort: bool,
    pub start_delay_enabled: bool,
    pub start_delay_secs: f32,
    pub fixed_duration_enabled: bool,
    pub fixed_duration_secs: f32,
    pub show_before_recording: bool,
    pub dark_theme: bool,
    pub system_audio: bool,
    pub system_audio_device: String,
    pub system_audio_gain: f32,
    pub mic: bool,
    pub mic_device: String,
    pub mic_gain: f32,
    pub camera: bool,
    pub camera_device: String,
    pub camera_resolution: u32,
    pub camera_fps: u32,
    pub camera_position: u32,
    pub camera_shape: u32,
    pub camera_width_percent: u32,
    pub camera_margin: u32,
    pub mouse_highlighter: bool,
    pub hl_mode: u32,
    pub hl_primary: bool,
    pub hl_secondary: bool,
    pub hl_middle: bool,
    pub hl_primary_color: u32,
    pub hl_secondary_color: u32,
    pub hl_middle_color: u32,
    pub hl_primary_cross: bool,
    pub hl_secondary_cross: bool,
    pub hl_middle_cross: bool,
    pub hl_always_color: u32,
    pub hl_radius: u32,
    pub hl_fade_delay: u32,
    pub hl_fade_duration: u32,
    pub hl_ripple_size: u32,
    pub hl_ripple_intensity: f32,
    pub hl_ripple_duration: u32,
    pub hl_follow_cursor: bool,
    pub hl_auto_activate: bool,
}

impl Default for Config {
    fn default() -> Self {
        let output_dir = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Videos")
            .join("Recordings");
        Self {
            fps: 30,
            bitrate_kbps: 10000,
            audio: AudioSource::System,
            output_dir,
            cursor: true,
            full_monitor_cursor: true,
            capture_mode: CaptureMode::Auto,
            debug_ui_capture: false,
            show_timer: true,
            show_labels: false,
            ask_confirm_abort: false,
            start_delay_enabled: false,
            start_delay_secs: 3.0,
            fixed_duration_enabled: false,
            fixed_duration_secs: 3.0,
            show_before_recording: true,
            dark_theme: true,
            system_audio: true,
            system_audio_device: String::new(),
            system_audio_gain: 1.0,
            mic: false,
            mic_device: String::new(),
            mic_gain: 1.0,
            camera: false,
            camera_device: String::new(),
            camera_resolution: 1,
            camera_fps: 30,
            camera_position: 3,
            camera_shape: 0,
            camera_width_percent: 20,
            camera_margin: 20,
            mouse_highlighter: false,
            hl_mode: 0,
            hl_primary: true,
            hl_secondary: true,
            hl_middle: false,
            hl_primary_color: 0xFFFF3B30,
            hl_secondary_color: 0xFF34C759,
            hl_middle_color: 0xFFFFCC00,
            hl_primary_cross: false,
            hl_secondary_cross: false,
            hl_middle_cross: false,
            hl_always_color: 0xFFFF3B30,
            hl_radius: 40,
            hl_fade_delay: 300,
            hl_fade_duration: 500,
            hl_ripple_size: 100,
            hl_ripple_intensity: 0.8,
            hl_ripple_duration: 500,
            hl_follow_cursor: false,
            hl_auto_activate: false,
        }
    }
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn config_path() -> PathBuf {
    match std::env::var_os("USERPROFILE") {
        Some(profile) => PathBuf::from(profile).join(".config").join("rec").join("rec.ini"),
        None => exe_dir().join("rec.ini"),
    }
}

fn load_config() -> Config {
    let mut cfg = Config::default();
    let path = config_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
            // Legacy location: one-time fallback to rec.ini next to rec.exe.
            let legacy = exe_dir().join("rec.ini");
            if legacy == path {
                return cfg;
            }
            match std::fs::read_to_string(&legacy) {
                Ok(t) => t,
                Err(_) => return cfg,
            }
        }
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim().trim_matches('"');
        match k.as_str() {
            "fps" => {
                if let Ok(n) = v.parse::<u32>() {
                    if (1..=120).contains(&n) {
                        cfg.fps = n;
                    }
                }
            }
            "bitrate_mbps" | "bitrate" => {
                if let Ok(n) = v.parse::<u32>() {
                    if (1..=100).contains(&n) {
                        cfg.bitrate_kbps = n * 1000;
                    }
                }
            }
            "bitrate_kbps" => {
                if let Ok(n) = v.parse::<u32>() {
                    if (100..=200_000).contains(&n) {
                        cfg.bitrate_kbps = n;
                    }
                }
            }
            "system_audio" => cfg.system_audio = parse_bool(v, true),
            "system_audio_device" => cfg.system_audio_device = v.to_string(),
            "system_audio_gain" => if let Ok(n) = v.parse::<f32>() { cfg.system_audio_gain = n.clamp(0.0, 4.0); },
            "microphone" | "mic_enabled" => cfg.mic = parse_bool(v, false),
            "microphone_device" | "mic_device" => cfg.mic_device = v.to_string(),
            "microphone_gain" | "mic_gain" => if let Ok(n) = v.parse::<f32>() { cfg.mic_gain = n.clamp(0.0, 4.0); },
            "camera" | "camera_enabled" => cfg.camera = parse_bool(v, false),
            "camera_device" => cfg.camera_device = v.to_string(),
            "camera_resolution" => if let Ok(n) = v.parse::<u32>() { cfg.camera_resolution = n.min(2); },
            "camera_fps" => if let Ok(n) = v.parse::<u32>() { cfg.camera_fps = n.clamp(1, 60); },
            "camera_position" => if let Ok(n) = v.parse::<u32>() { cfg.camera_position = n.min(3); },
            "camera_shape" => if let Ok(n) = v.parse::<u32>() { cfg.camera_shape = n.min(1); },
            "camera_width_percent" => if let Ok(n) = v.parse::<u32>() { cfg.camera_width_percent = n.clamp(5, 50); },
            "camera_margin" => if let Ok(n) = v.parse::<u32>() { cfg.camera_margin = n.min(1000); },
            "mouse_highlighter" => cfg.mouse_highlighter = parse_bool(v, false),
            "hl_mode" => if let Ok(n) = v.parse::<u32>() { cfg.hl_mode = n.min(1); },
            "hl_primary" => cfg.hl_primary = parse_bool(v, true),
            "hl_secondary" => cfg.hl_secondary = parse_bool(v, true),
            "hl_middle" => cfg.hl_middle = parse_bool(v, false),
            "hl_primary_color" => cfg.hl_primary_color = parse_color(v, cfg.hl_primary_color),
            "hl_secondary_color" => cfg.hl_secondary_color = parse_color(v, cfg.hl_secondary_color),
            "hl_middle_color" => cfg.hl_middle_color = parse_color(v, cfg.hl_middle_color),
            "hl_primary_cross" => cfg.hl_primary_cross = parse_bool(v, false),
            "hl_secondary_cross" => cfg.hl_secondary_cross = parse_bool(v, false),
            "hl_middle_cross" => cfg.hl_middle_cross = parse_bool(v, false),
            "hl_always_color" => cfg.hl_always_color = parse_color(v, cfg.hl_always_color),
            "hl_radius" => if let Ok(n) = v.parse::<u32>() { cfg.hl_radius = n.clamp(5, 500); },
            "hl_fade_delay" => if let Ok(n) = v.parse::<u32>() { cfg.hl_fade_delay = n.min(10000); },
            "hl_fade_duration" => if let Ok(n) = v.parse::<u32>() { cfg.hl_fade_duration = n.min(10000); },
            "hl_ripple_size" => if let Ok(n) = v.parse::<u32>() { cfg.hl_ripple_size = n.clamp(10, 300); },
            "hl_ripple_intensity" => if let Ok(n) = v.parse::<f32>() { cfg.hl_ripple_intensity = n.clamp(0.15, 1.35); },
            "hl_ripple_duration" => if let Ok(n) = v.parse::<u32>() { cfg.hl_ripple_duration = n.clamp(60, 2000); },
            "hl_follow_cursor" => cfg.hl_follow_cursor = parse_bool(v, false),
            "hl_auto_activate" => cfg.hl_auto_activate = parse_bool(v, false),
            "audio" => match v.to_ascii_lowercase().as_str() {
                "none" | "off" | "0" => { cfg.audio = AudioSource::None; cfg.system_audio = false; cfg.mic = false; }
                "mic" | "microphone" => { cfg.audio = AudioSource::Mic; cfg.system_audio = false; cfg.mic = true; }
                "system" | "loopback" => { cfg.audio = AudioSource::System; cfg.system_audio = true; cfg.mic = false; }
                _ => {}
            },
            "cursor" => cfg.cursor = parse_bool(v, true),
            "full_monitor" => cfg.full_monitor_cursor = v.eq_ignore_ascii_case("cursor") || v == "1",
            "capture" => match v.to_ascii_lowercase().as_str() {
                "wgc" => cfg.capture_mode = CaptureMode::Wgc,
                "gdi" => cfg.capture_mode = CaptureMode::Gdi,
                "auto" => cfg.capture_mode = CaptureMode::Auto,
                _ => {}
            },
            "show_recording_timer" => cfg.show_timer = parse_bool(v, true),
            "show_button_labels" => cfg.show_labels = parse_bool(v, false),
            "ask_confirmation_on_abort" => cfg.ask_confirm_abort = parse_bool(v, false),
            "start_delay_enabled" => cfg.start_delay_enabled = parse_bool(v, false),
            "start_delay" | "start_delay_secs" => if let Ok(n) = v.parse::<f32>() { if (0.0..=30.0).contains(&n) { cfg.start_delay_secs = n; } },
            "fixed_duration_enabled" => cfg.fixed_duration_enabled = parse_bool(v, false),
            "fixed_duration" | "duration_secs" => if let Ok(n) = v.parse::<f32>() { if (0.1..=86400.0).contains(&n) { cfg.fixed_duration_secs = n; } },
            "show_before_recording" => cfg.show_before_recording = parse_bool(v, true),
            "theme" => cfg.dark_theme = !v.eq_ignore_ascii_case("light"),
            "output_dir" => {
                let p = PathBuf::from(v);
                cfg.output_dir = if p.is_absolute() { p } else { exe_dir().join(p) };
            }
            _ => {}
        }
    }
    cfg
}

fn parse_color(v: &str, default: u32) -> u32 {
    let t = v.trim().trim_start_matches('#').trim_start_matches("0x");
    u32::from_str_radix(t, 16).map(|n| if t.len() <= 6 { 0xFF00_0000 | n } else { n }).unwrap_or(default)
}

fn parse_bool(v: &str, default: bool) -> bool {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

fn parse_rect(s: &str) -> Option<Rect> {
    let mut it = s.split([',', 'x']);
    let x = it.next()?.trim().parse().ok()?;
    let y = it.next()?.trim().parse().ok()?;
    let w = it.next()?.trim().parse().ok()?;
    let h = it.next()?.trim().parse().ok()?;
    Some(Rect { x, y, w, h })
}

fn parse_audio(s: &str) -> Option<AudioSource> {
    match s.to_ascii_lowercase().as_str() {
        "none" | "off" | "0" => Some(AudioSource::None),
        "mic" | "microphone" => Some(AudioSource::Mic),
        "system" | "loopback" => Some(AudioSource::System),
        _ => None,
    }
}

pub(crate) fn unique_output_path(dir: &Path) -> PathBuf {
    let stamp = timestamp_name();
    let mut p = dir.join(format!("rec-{stamp}.mp4"));
    let mut n = 1;
    while p.exists() {
        p = dir.join(format!("rec-{stamp}-{n}.mp4"));
        n += 1;
    }
    p
}

fn monitor_rect_for_full(cfg: &Config) -> Result<Rect> {
    let r = if cfg.full_monitor_cursor {
        capture::monitor_rect_at_cursor()?
    } else {
        capture::primary_monitor_rect()?
    };
    capture::clamp_even_rect(r, r).ok_or_else(|| "invalid monitor rect".into())
}

fn main() {
    // Find --log early so every line lands in the requested file.
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut log_path = std::env::temp_dir().join("winrec.log");
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--log" {
            if let Some(p) = args.get(i + 1) {
                log_path = PathBuf::from(p);
            }
            i += 1;
        }
        i += 1;
    }
    if let Some(parent) = log_path.parent() {
        let _ = create_dir_all(parent);
    }
    let _ = LOG_PATH.set(log_path);

    let code = match run(args) {
        Ok(()) => 0,
        Err(e) => {
            log_line(format!("error: {e}"));
            1
        }
    };
    std::process::exit(code);
}

fn run(args: Vec<OsString>) -> Result<()> {
    overlay_dpi_init();
    let mut cfg = load_config();

    let mut cmd = String::new();
    let mut region: Option<Rect> = None;
    let mut duration: Option<Duration> = None;
    let mut out: Option<PathBuf> = None;
    let mut full_flag = false;
    let mut i = 0;
    let arg_strings: Vec<String> = args.iter().map(|s| s.to_string_lossy().into_owned()).collect();
    while i < arg_strings.len() {
        let a = arg_strings[i].as_str();
        match a {
            "toggle" | "full" | "stop" | "abort" | "pause" | "region" | "record" => {
                if cmd.is_empty() {
                    cmd = a.to_string();
                }
            }
            "--region" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--region needs x,y,w,h")?;
                region = Some(parse_rect(v).ok_or("invalid --region value")?);
            }
            "--full" => full_flag = true,
            "--duration" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--duration needs seconds")?;
                let secs: f64 = v.parse().map_err(|_| "invalid --duration")?;
                if secs > 0.0 {
                    duration = Some(Duration::from_secs_f64(secs));
                }
            }
            "--out" => {
                i += 1;
                let v = args.get(i).ok_or("--out needs a path")?;
                out = Some(PathBuf::from(v));
            }
            "--output-dir" | "--dir" => {
                i += 1;
                let v = args.get(i).ok_or("--output-dir needs a folder")?;
                cfg.output_dir = PathBuf::from(v);
            }
            "--fps" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--fps needs a number")?;
                let n: u32 = v.parse().map_err(|_| "invalid --fps")?;
                if (1..=120).contains(&n) {
                    cfg.fps = n;
                }
            }
            "--bitrate" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--bitrate needs Mbps")?;
                let n: u32 = v.parse().map_err(|_| "invalid --bitrate")?;
                if (1..=100).contains(&n) {
                    cfg.bitrate_kbps = n * 1000;
                }
            }
            "--bitrate-kbps" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--bitrate-kbps needs kbps")?;
                let n: u32 = v.parse().map_err(|_| "invalid --bitrate-kbps")?;
                if (100..=200_000).contains(&n) {
                    cfg.bitrate_kbps = n;
                }
            }
            "--audio" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--audio needs none|system|mic")?;
                cfg.audio = parse_audio(v).ok_or("invalid --audio")?;
                cfg.system_audio = cfg.audio == AudioSource::System;
                cfg.mic = cfg.audio == AudioSource::Mic;
            }
            "--capture" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--capture needs auto|wgc|gdi")?;
                cfg.capture_mode = match v.to_ascii_lowercase().as_str() {
                    "auto" => CaptureMode::Auto,
                    "wgc" => CaptureMode::Wgc,
                    "gdi" => CaptureMode::Gdi,
                    _ => return Err("invalid --capture (auto|wgc|gdi)".into()),
                };
            }
            "--no-cursor" => cfg.cursor = false,
            "--labels" => cfg.show_labels = true,
            "--skip-setup" | "--no-setup" => cfg.show_before_recording = false,
            "--no-timer" => cfg.show_timer = false,
            "--ask-abort" => cfg.ask_confirm_abort = true,
            "--delay" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--delay needs seconds")?;
                let n: f32 = v.parse().map_err(|_| "invalid --delay")?;
                cfg.start_delay_enabled = n > 0.0;
                if n > 0.0 { cfg.start_delay_secs = n; }
            }
            "--fixed-duration" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--fixed-duration needs seconds")?;
                let n: f32 = v.parse().map_err(|_| "invalid --fixed-duration")?;
                if n > 0.0 { cfg.fixed_duration_enabled = true; cfg.fixed_duration_secs = n; }
            }
            // Test-only: let screen capture tools see the ShareX-style bar/border.
            "--debug-ui-capture" => cfg.debug_ui_capture = true,
            "--no-indicator" => {} // accepted for backward compatibility; border is part of the ShareX UI now
            "--primary" => cfg.full_monitor_cursor = false,
            "--log" => i += 1,
            other if other.starts_with("--") => {
                return Err(format!("unknown option: {other}").into());
            }
            other => {
                return Err(format!("unknown argument: {other}").into());
            }
        }
        i += 1;
    }
    if cmd.is_empty() {
        cmd = if region.is_some() || full_flag {
            "record".to_string()
        } else {
            "toggle".to_string()
        };
    }

    match cmd.as_str() {
        "stop" => {
            if !is_active() {
                log_line("stop: nothing recording");
            } else if signal_retrying(STOP_NAME) {
                log_line("stop: signaled active recording");
            } else {
                log_line("stop: active recording not responding");
            }
            Ok(())
        }
        "pause" => {
            if !is_active() {
                log_line("pause: nothing recording");
            } else if signal_retrying(PAUSE_NAME) {
                log_line("pause: signaled active recording");
            } else {
                log_line("pause: active session not responding");
            }
            Ok(())
        }
        "abort" => {
            if !is_active() {
                log_line("abort: nothing recording");
            } else if signal_retrying(ABORT_NAME) {
                log_line("abort: signaled active recording");
            } else {
                log_line("abort: active recording not responding");
            }
            Ok(())
        }
        "toggle" | "region" => {
            if is_active() {
                if signal_retrying(TOGGLE_NAME) {
                    log_line("toggle: signaled active session");
                } else {
                    log_line("toggle: active session not responding");
                }
                return Ok(());
            }
            start_region(cfg)
        }
        "full" => {
            if is_active() {
                if signal_retrying(TOGGLE_NAME) {
                    log_line("full: signaled active session");
                } else {
                    log_line("full: active session not responding");
                }
                return Ok(());
            }
            let rect = monitor_rect_for_full(&cfg)?;
            let Some(session) = Session::begin()? else {
                log_line("full: another session appeared");
                return Ok(());
            };
            session.reset_events();
            run_setup_and_record(cfg, rect, &session)
        }
        "record" => {
            let rect = if let Some(r) = region {
                let vs = capture::virtual_screen_rect();
                capture::clamp_even_rect(r, vs).ok_or("region outside screen or too small")?
            } else if full_flag {
                monitor_rect_for_full(&cfg)?
            } else {
                return Err("record needs --region x,y,w,h or --full".into());
            };
            let Some(session) = Session::begin()? else {
                return Err("recording already active".into());
            };
            session.reset_events();
            let out_path = out.unwrap_or_else(|| {
                let _ = create_dir_all(&cfg.output_dir);
                unique_output_path(&cfg.output_dir)
            });
            let rec = Recorder::spawn(&cfg, rect, out_path.clone(), duration)?;
            let mut discard = false;
            loop {
                if rec.is_finished() {
                    break;
                }
                unsafe {
                    if WaitForSingleObject(session.stop_event, 0) == WAIT_OBJECT_0
                        || WaitForSingleObject(session.toggle_event, 0) == WAIT_OBJECT_0
                    {
                        rec.request_stop();
                    }
                    if WaitForSingleObject(session.abort_event, 0) == WAIT_OBJECT_0 {
                        discard = true;
                        rec.request_stop();
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            rec.finish(discard)
        }
        _ => Err(format!("unknown command: {cmd}").into()),
    }
}

fn start_region(cfg: Config) -> Result<()> {
    let Some(session) = Session::begin()? else {
        log_line("start: another recording instance appeared");
        return Ok(());
    };
    log_line(format!(
        "picker: waiting for selection fps={} audio={:?} out_dir={}",
        cfg.fps,
        cfg.audio,
        cfg.output_dir.display()
    ));
    let picked = picker::pick_region(session.record_events(), &cfg)?;
    let Some(rect) = picked else {
        log_line("picker: cancelled");
        return Ok(());
    };
    if session.any_signaled() {
        log_line("picker: stop requested before capture started");
        return Ok(());
    }
    let bounds = capture::virtual_screen_rect();
    let Some(rect) = capture::clamp_even_rect(rect, bounds) else {
        log_line("picker: selected region too small");
        return Ok(());
    };
    log_line(format!(
        "picker: selected region={},{} {}x{} out_dir={}",
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        cfg.output_dir.display()
    ));
    run_setup_and_record(cfg, rect, &session)
}

fn run_setup_and_record(mut cfg: Config, rect: Rect, session: &Session) -> Result<()> {
    if cfg.show_before_recording {
        session.reset_events();
        let debug_ui = cfg.debug_ui_capture;
        let record = match setupbar::run(&mut cfg, rect, session.record_events(), debug_ui) {
            Ok(r) => r,
            Err(e) => {
                log_line(format!("setup: failed: {e}"));
                return Err(e.into());
            }
        };
        save_config(&cfg);
        if !record {
            log_line("setup: cancelled");
            return Ok(());
        }
        log_line(format!(
            "setup: record region={},{} {}x{} fps={} bitrate_kbps={} delay={} fixed={:?} labels={} timer={} system_audio={} mic={} camera={} highlighter={}",
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            cfg.fps,
            cfg.bitrate_kbps,
            if cfg.start_delay_enabled { cfg.start_delay_secs } else { 0.0 },
            if cfg.fixed_duration_enabled { Some(cfg.fixed_duration_secs) } else { None::<f32> },
            cfg.show_labels,
            cfg.show_timer,
            cfg.system_audio,
            cfg.mic,
            cfg.camera,
            cfg.mouse_highlighter
        ));
    }
    session.reset_events();
    run_recordbar(cfg, rect, session)
}

fn save_config(cfg: &Config) {
    use std::fmt::Write as _;
    let mut s = String::new();
    let b = |v: bool| if v { "1" } else { "0" };
    let _ = writeln!(s, "fps={}", cfg.fps);
    let _ = writeln!(s, "bitrate_kbps={}", cfg.bitrate_kbps);
    let _ = writeln!(s, "output_dir={}", cfg.output_dir.display());
    let _ = writeln!(s, "cursor={}", b(cfg.cursor));
    let _ = writeln!(s, "capture={}", match cfg.capture_mode { CaptureMode::Auto => "auto", CaptureMode::Wgc => "wgc", CaptureMode::Gdi => "gdi" });
    let _ = writeln!(s, "theme={}", if cfg.dark_theme { "dark" } else { "light" });
    let _ = writeln!(s, "system_audio={}", b(cfg.system_audio));
    let _ = writeln!(s, "system_audio_device={}", cfg.system_audio_device);
    let _ = writeln!(s, "system_audio_gain={:.2}", cfg.system_audio_gain);
    let _ = writeln!(s, "microphone={}", b(cfg.mic));
    let _ = writeln!(s, "microphone_device={}", cfg.mic_device);
    let _ = writeln!(s, "microphone_gain={:.2}", cfg.mic_gain);
    let _ = writeln!(s, "camera={}", b(cfg.camera));
    let _ = writeln!(s, "camera_device={}", cfg.camera_device);
    let _ = writeln!(s, "camera_resolution={}", cfg.camera_resolution);
    let _ = writeln!(s, "camera_fps={}", cfg.camera_fps);
    let _ = writeln!(s, "camera_position={}", cfg.camera_position);
    let _ = writeln!(s, "camera_shape={}", cfg.camera_shape);
    let _ = writeln!(s, "camera_width_percent={}", cfg.camera_width_percent);
    let _ = writeln!(s, "camera_margin={}", cfg.camera_margin);
    let _ = writeln!(s, "mouse_highlighter={}", b(cfg.mouse_highlighter));
    let _ = writeln!(s, "show_before_recording={}", b(cfg.show_before_recording));
    let _ = writeln!(s, "show_recording_timer={}", b(cfg.show_timer));
    let _ = writeln!(s, "show_button_labels={}", b(cfg.show_labels));
    let _ = writeln!(s, "ask_confirmation_on_abort={}", b(cfg.ask_confirm_abort));
    let _ = writeln!(s, "start_delay_enabled={}", b(cfg.start_delay_enabled));
    let _ = writeln!(s, "start_delay={}", cfg.start_delay_secs);
    let _ = writeln!(s, "fixed_duration_enabled={}", b(cfg.fixed_duration_enabled));
    let _ = writeln!(s, "fixed_duration={}", cfg.fixed_duration_secs);
    let _ = writeln!(s, "hl_mode={}", cfg.hl_mode);
    let _ = writeln!(s, "hl_primary={}", b(cfg.hl_primary));
    let _ = writeln!(s, "hl_secondary={}", b(cfg.hl_secondary));
    let _ = writeln!(s, "hl_middle={}", b(cfg.hl_middle));
    let _ = writeln!(s, "hl_primary_color={:08X}", cfg.hl_primary_color);
    let _ = writeln!(s, "hl_secondary_color={:08X}", cfg.hl_secondary_color);
    let _ = writeln!(s, "hl_middle_color={:08X}", cfg.hl_middle_color);
    let _ = writeln!(s, "hl_primary_cross={}", b(cfg.hl_primary_cross));
    let _ = writeln!(s, "hl_secondary_cross={}", b(cfg.hl_secondary_cross));
    let _ = writeln!(s, "hl_middle_cross={}", b(cfg.hl_middle_cross));
    let _ = writeln!(s, "hl_always_color={:08X}", cfg.hl_always_color);
    let _ = writeln!(s, "hl_radius={}", cfg.hl_radius);
    let _ = writeln!(s, "hl_fade_delay={}", cfg.hl_fade_delay);
    let _ = writeln!(s, "hl_fade_duration={}", cfg.hl_fade_duration);
    let _ = writeln!(s, "hl_ripple_size={}", cfg.hl_ripple_size);
    let _ = writeln!(s, "hl_ripple_intensity={:.2}", cfg.hl_ripple_intensity);
    let _ = writeln!(s, "hl_ripple_duration={}", cfg.hl_ripple_duration);
    let _ = writeln!(s, "hl_follow_cursor={}", b(cfg.hl_follow_cursor));
    let _ = writeln!(s, "hl_auto_activate={}", b(cfg.hl_auto_activate));
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("ini.tmp");
    if std::fs::write(&tmp, s).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn run_recordbar(cfg: Config, rect: Rect, session: &Session) -> Result<()> {
    let opts = recordbar::RecordOptions {
        show_timer: cfg.show_timer,
        show_labels: cfg.show_labels,
        ask_confirm_abort: cfg.ask_confirm_abort,
        start_delay_secs: if cfg.start_delay_enabled { cfg.start_delay_secs } else { 0.0 },
        fixed_duration_secs: if cfg.fixed_duration_enabled { Some(cfg.fixed_duration_secs) } else { None },
        dark: cfg.dark_theme,
        debug_ui_capture: cfg.debug_ui_capture,
    };
    match recordbar::run(cfg, rect, opts, session.record_events()) {
        recordbar::RecOutcome::Saved(p) => {
            log_line(format!("done: saved {}", p.display()));
            Ok(())
        }
        recordbar::RecOutcome::Aborted => {
            log_line("done: aborted");
            Ok(())
        }
        recordbar::RecOutcome::Failed(e) => Err(e.into()),
    }
}

fn overlay_dpi_init() {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
}
