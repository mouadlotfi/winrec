#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod camera;
mod capture;
mod config;
mod devices;
mod encoder;
mod gfx;
mod highlighter;
mod icons_gen;
mod ipc;
mod log;
mod media;
mod nv12;
mod paths;
mod picker;
mod popup;
mod recordbar;
mod recorder;
mod setupbar;
mod theme;
mod tip;
mod ui;

use std::ffi::OsString;
use std::fs::create_dir_all;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use capture::Rect;
use config::Config;
use ipc::Session;
use log::log_line;
use paths::unique_output_path;
use recorder::Recorder;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::WaitForSingleObject;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn parse_rect(s: &str) -> Option<Rect> {
    let mut it = s.split([',', 'x']);
    let x = it.next()?.trim().parse().ok()?;
    let y = it.next()?.trim().parse().ok()?;
    let w = it.next()?.trim().parse().ok()?;
    let h = it.next()?.trim().parse().ok()?;
    Some(Rect { x, y, w, h })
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
    // --log is read before anything else so startup lines land in the requested file.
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
    log::set_log_path(log_path);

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
    let mut cfg = config::load();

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
                cfg.set_fps(n);
            }
            "--bitrate" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--bitrate needs Mbps")?;
                let n: u32 = v.parse().map_err(|_| "invalid --bitrate")?;
                cfg.set_bitrate_mbps(n);
            }
            "--bitrate-kbps" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--bitrate-kbps needs kbps")?;
                let n: u32 = v.parse().map_err(|_| "invalid --bitrate-kbps")?;
                cfg.set_bitrate_kbps(n);
            }
            "--audio" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--audio needs none|system|mic")?;
                if !config::set_audio(&mut cfg, v) {
                    return Err("invalid --audio".into());
                }
            }
            "--capture" => {
                i += 1;
                let v = arg_strings.get(i).ok_or("--capture needs auto|wgc|gdi")?;
                if !cfg.set_capture(v) {
                    return Err("invalid --capture (auto|wgc|gdi)".into());
                }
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
            // Accepted for backward compatibility; the border is part of the ShareX UI now.
            "--no-indicator" => {}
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
        "stop" | "pause" | "abort" => {
            let (name, label) = match cmd.as_str() {
                "stop" => (ipc::STOP_NAME, "stop"),
                "pause" => (ipc::PAUSE_NAME, "pause"),
                _ => (ipc::ABORT_NAME, "abort"),
            };
            if !ipc::is_active() {
                log_line(format!("{label}: nothing recording"));
            } else if ipc::signal_retrying(name) {
                log_line(format!("{label}: signaled active recording"));
            } else {
                log_line(format!("{label}: active recording not responding"));
            }
            Ok(())
        }
        "toggle" | "full" | "region" => {
            if ipc::is_active() {
                if ipc::signal_retrying(ipc::TOGGLE_NAME) {
                    log_line(format!("{cmd}: signaled active session"));
                } else {
                    log_line(format!("{cmd}: active session not responding"));
                }
                return Ok(());
            }
            if cmd == "full" {
                let rect = monitor_rect_for_full(&cfg)?;
                let Some(session) = Session::begin()? else {
                    log_line("full: another session appeared");
                    return Ok(());
                };
                session.reset_events();
                run_setup_and_record(cfg, rect, &session)
            } else {
                start_region(cfg)
            }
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
            let events = session.record_events();
            let mut discard = false;
            loop {
                if rec.is_finished() {
                    break;
                }
                unsafe {
                    if WaitForSingleObject(events.stop, 0) == WAIT_OBJECT_0
                        || WaitForSingleObject(events.toggle, 0) == WAIT_OBJECT_0
                    {
                        rec.request_stop();
                    }
                    if WaitForSingleObject(events.abort, 0) == WAIT_OBJECT_0 {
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
        "picker: waiting for selection fps={} audio={} out_dir={}",
        cfg.fps,
        cfg.audio_config().describe(),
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
        let record = match setupbar::run(&mut cfg, rect, session.record_events()) {
            Ok(r) => r,
            Err(e) => {
                log_line(format!("setup: failed: {e}"));
                return Err(e.into());
            }
        };
        config::save(&cfg);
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
    match recordbar::run(cfg, rect, session.record_events()) {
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
