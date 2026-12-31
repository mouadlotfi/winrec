// Persistent settings (rec.ini): defaults, loader, and writer.

use std::path::PathBuf;

use crate::audio::AudioConfig;
use crate::capture::CaptureMode;

#[derive(Clone, Debug)]
pub struct Config {
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub output_dir: PathBuf,
    pub cursor: bool,
    pub full_monitor_cursor: bool,
    pub capture_mode: CaptureMode,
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

impl Config {
    pub fn set_fps(&mut self, n: u32) -> bool {
        if (1..=120).contains(&n) {
            self.fps = n;
            true
        } else {
            false
        }
    }

    pub fn set_bitrate_mbps(&mut self, n: u32) -> bool {
        if (1..=100).contains(&n) {
            self.bitrate_kbps = n * 1000;
            true
        } else {
            false
        }
    }

    pub fn set_bitrate_kbps(&mut self, n: u32) -> bool {
        if (100..=200_000).contains(&n) {
            self.bitrate_kbps = n;
            true
        } else {
            false
        }
    }

    pub fn set_capture(&mut self, value: &str) -> bool {
        self.capture_mode = match value.to_ascii_lowercase().as_str() {
            "auto" => CaptureMode::Auto,
            "wgc" => CaptureMode::Wgc,
            "gdi" => CaptureMode::Gdi,
            _ => return false,
        };
        true
    }

    pub fn audio_config(&self) -> AudioConfig {
        AudioConfig {
            system: self.system_audio,
            system_device: self.system_audio_device.clone(),
            system_gain: self.system_audio_gain,
            mic: self.mic,
            mic_device: self.mic_device.clone(),
            mic_gain: self.mic_gain,
        }
    }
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
            output_dir,
            cursor: true,
            full_monitor_cursor: true,
            capture_mode: CaptureMode::Auto,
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

pub fn config_path() -> PathBuf {
    match std::env::var_os("USERPROFILE") {
        Some(profile) => PathBuf::from(profile).join(".config").join("rec").join("rec.ini"),
        None => exe_dir().join("rec.ini"),
    }
}

pub fn load() -> Config {
    let mut cfg = Config::default();
    let path = config_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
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
        apply(&mut cfg, k.trim().to_ascii_lowercase().as_str(), v.trim().trim_matches('"'));
    }
    cfg
}

pub fn set_audio(cfg: &mut Config, value: &str) -> bool {
    match value.to_ascii_lowercase().as_str() {
        "none" | "off" | "0" => {
            cfg.system_audio = false;
            cfg.mic = false;
        }
        "mic" | "microphone" => {
            cfg.system_audio = false;
            cfg.mic = true;
        }
        "system" | "loopback" => {
            cfg.system_audio = true;
            cfg.mic = false;
        }
        _ => return false,
    }
    true
}

fn apply(cfg: &mut Config, k: &str, v: &str) {
    let parse_u32 = |v: &str| v.parse::<u32>().ok();
    let parse_f32 = |v: &str| v.parse::<f32>().ok();
    match k {
        "fps" => if let Some(n) = parse_u32(v) { cfg.set_fps(n); },
        "bitrate_mbps" | "bitrate" => if let Some(n) = parse_u32(v) { cfg.set_bitrate_mbps(n); },
        "bitrate_kbps" => if let Some(n) = parse_u32(v) { cfg.set_bitrate_kbps(n); },
        "system_audio" => cfg.system_audio = parse_bool(v, true),
        "system_audio_device" => cfg.system_audio_device = v.to_string(),
        "system_audio_gain" => if let Some(n) = parse_f32(v) { cfg.system_audio_gain = n.clamp(0.0, 4.0); },
        "microphone" | "mic_enabled" => cfg.mic = parse_bool(v, false),
        "microphone_device" | "mic_device" => cfg.mic_device = v.to_string(),
        "microphone_gain" | "mic_gain" => if let Some(n) = parse_f32(v) { cfg.mic_gain = n.clamp(0.0, 4.0); },
        "audio" => { set_audio(cfg, v); }
        "camera" | "camera_enabled" => cfg.camera = parse_bool(v, false),
        "camera_device" => cfg.camera_device = v.to_string(),
        "camera_resolution" => if let Some(n) = parse_u32(v) { cfg.camera_resolution = n.min(2); },
        "camera_fps" => if let Some(n) = parse_u32(v) { cfg.camera_fps = n.clamp(1, 60); },
        "camera_position" => if let Some(n) = parse_u32(v) { cfg.camera_position = n.min(3); },
        "camera_shape" => if let Some(n) = parse_u32(v) { cfg.camera_shape = n.min(1); },
        "camera_width_percent" => if let Some(n) = parse_u32(v) { cfg.camera_width_percent = n.clamp(5, 50); },
        "camera_margin" => if let Some(n) = parse_u32(v) { cfg.camera_margin = n.min(1000); },
        "mouse_highlighter" => cfg.mouse_highlighter = parse_bool(v, false),
        "hl_mode" => if let Some(n) = parse_u32(v) { cfg.hl_mode = n.min(1); },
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
        "hl_radius" => if let Some(n) = parse_u32(v) { cfg.hl_radius = n.clamp(5, 500); },
        "hl_fade_delay" => if let Some(n) = parse_u32(v) { cfg.hl_fade_delay = n.min(10000); },
        "hl_fade_duration" => if let Some(n) = parse_u32(v) { cfg.hl_fade_duration = n.min(10000); },
        "hl_ripple_size" => if let Some(n) = parse_u32(v) { cfg.hl_ripple_size = n.clamp(10, 300); },
        "hl_ripple_intensity" => if let Some(n) = parse_f32(v) { cfg.hl_ripple_intensity = n.clamp(0.15, 1.35); },
        "hl_ripple_duration" => if let Some(n) = parse_u32(v) { cfg.hl_ripple_duration = n.clamp(60, 2000); },
        "hl_follow_cursor" => cfg.hl_follow_cursor = parse_bool(v, false),
        "hl_auto_activate" => cfg.hl_auto_activate = parse_bool(v, false),
        "cursor" => cfg.cursor = parse_bool(v, true),
        "full_monitor" => cfg.full_monitor_cursor = v.eq_ignore_ascii_case("cursor") || v == "1",
        "capture" => { cfg.set_capture(v); }
        "show_recording_timer" => cfg.show_timer = parse_bool(v, true),
        "show_button_labels" => cfg.show_labels = parse_bool(v, false),
        "ask_confirmation_on_abort" => cfg.ask_confirm_abort = parse_bool(v, false),
        "start_delay_enabled" => cfg.start_delay_enabled = parse_bool(v, false),
        "start_delay" | "start_delay_secs" => if let Some(n) = parse_f32(v).filter(|n| (0.0..=30.0).contains(n)) { cfg.start_delay_secs = n; },
        "fixed_duration_enabled" => cfg.fixed_duration_enabled = parse_bool(v, false),
        "fixed_duration" | "duration_secs" => if let Some(n) = parse_f32(v).filter(|n| (0.1..=86400.0).contains(n)) { cfg.fixed_duration_secs = n; },
        "show_before_recording" => cfg.show_before_recording = parse_bool(v, true),
        "theme" => cfg.dark_theme = !v.eq_ignore_ascii_case("light"),
        "output_dir" => {
            let p = PathBuf::from(v);
            cfg.output_dir = if p.is_absolute() { p } else { exe_dir().join(p) };
        }
        _ => {}
    }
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

pub fn save(cfg: &Config) {
    use std::fmt::Write as _;
    let mut s = String::new();
    let b = |v: bool| if v { "1" } else { "0" };
    let _ = writeln!(s, "fps={}", cfg.fps);
    let _ = writeln!(s, "bitrate_kbps={}", cfg.bitrate_kbps);
    let _ = writeln!(s, "output_dir={}", cfg.output_dir.display());
    let _ = writeln!(s, "cursor={}", b(cfg.cursor));
    let _ = writeln!(s, "capture={}", match cfg.capture_mode { CaptureMode::Auto => "auto", CaptureMode::Wgc => "wgc", CaptureMode::Gdi => "gdi" });
    let _ = writeln!(s, "theme={}", if cfg.dark_theme { "dark" } else { "light" });
    let _ = writeln!(s, "full_monitor={}", if cfg.full_monitor_cursor { "cursor" } else { "primary" });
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
