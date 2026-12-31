use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::audio::{self, AudioConfig};
use crate::camera::CameraFeed;
use crate::highlighter::Highlighter;
use crate::capture::{CaptureSource, Rect};
use crate::encoder::Encoder;
use crate::nv12;
use crate::{log_line, Config, MediaMsg};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(uperiod: u32) -> u32;
    fn timeEndPeriod(uperiod: u32) -> u32;
}

pub(crate) struct TimerResolution;
impl TimerResolution {
    pub(crate) fn new() -> Self {
        unsafe {
            timeBeginPeriod(1);
        }
        Self
    }
}
impl Drop for TimerResolution {
    fn drop(&mut self) {
        unsafe {
            timeEndPeriod(1);
        }
    }
}

pub(crate) struct MfGuard;
impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Media::MediaFoundation::MFShutdown();
        }
    }
}

pub struct Recorder {
    stop: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<()>>>,
    pub out_path: PathBuf,
    pub started_at: Arc<Mutex<Option<Instant>>>,
    frames: Arc<AtomicU64>,
}

impl Recorder {
    pub fn spawn(cfg: &Config, rect: Rect, out_path: PathBuf, duration: Option<Duration>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let started_at = Arc::new(Mutex::new(None));
        let frames = Arc::new(AtomicU64::new(0));
        let cfg2 = cfg.clone();
        let out2 = out_path.clone();
        let stop2 = stop.clone();
        let pause2 = pause.clone();
        let started2 = started_at.clone();
        let frames2 = frames.clone();
        let handle = thread::Builder::new()
            .name("recorder".into())
            .spawn(move || {
                record_worker(cfg2, rect, out2, duration, stop2, pause2, started2, frames2)
            })
            .map_err(|e| format!("spawn recorder thread: {e}"))?;
        Ok(Self {
            stop,
            pause,
            handle: Some(handle),
            out_path,
            started_at,
            frames,
        })
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause.store(paused, Ordering::Relaxed);
    }

    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().map(|h| h.is_finished()).unwrap_or(true)
    }

    /// Joins the worker, removes the file if `discard` or the worker failed,
    /// and logs the final outcome.
    pub fn finish(mut self, discard: bool) -> Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        let result: Result<()> = match self.handle.take() {
            Some(h) => match h.join() {
                Ok(r) => r,
                Err(_) => Err("recorder thread panicked".into()),
            },
            None => Ok(()),
        };
        let frames = self.frames.load(Ordering::Relaxed);
        let elapsed = self
            .started_at
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        if discard || result.is_err() {
            match std::fs::remove_file(&self.out_path) {
                Ok(()) => {
                    if discard {
                        log_line(format!(
                            "discarded: path={} frames={}",
                            self.out_path.display(),
                            frames
                        ));
                    } else {
                        log_line(format!(
                            "removed failed recording: path={}",
                            self.out_path.display()
                        ));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => log_line(format!("remove file failed: {e}")),
            }
        } else {
            let size = std::fs::metadata(&self.out_path).map(|m| m.len()).unwrap_or(0);
            log_line(format!(
                "saved: path={} frames={} elapsed={:.2}s bytes={}",
                self.out_path.display(),
                frames,
                elapsed,
                size
            ));
        }
        result
    }
}

fn record_worker(
    cfg: Config,
    rect: Rect,
    out_path: PathBuf,
    duration: Option<Duration>,
    stop: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    started_at: Arc<Mutex<Option<Instant>>>,
    frames: Arc<AtomicU64>,
) -> Result<()> {
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let audio_cfg = AudioConfig {
        system: cfg.system_audio,
        system_device: cfg.system_audio_device.clone(),
        system_gain: cfg.system_audio_gain,
        mic: cfg.mic,
        mic_device: cfg.mic_device.clone(),
        mic_gain: cfg.mic_gain,
    };
    log_line(format!(
        "record: region={},{} {}x{} fps={} bitrate_kbps={} audio={} cursor={} capture={:?} out={}",
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        cfg.fps,
        cfg.bitrate_kbps,
        audio_cfg.describe(),
        cfg.cursor,
        cfg.capture_mode,
        out_path.display()
    ));
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        );
        windows::Win32::Media::MediaFoundation::MFStartup(
            windows::Win32::Media::MediaFoundation::MF_VERSION,
            windows::Win32::Media::MediaFoundation::MFSTARTUP_FULL,
        )?;
    }
    let _mf = MfGuard;
    let _timer = TimerResolution::new();

    let mut capture = CaptureSource::new(rect, cfg.cursor, cfg.capture_mode)?;
    let camera_feed = if cfg.camera {
        match CameraFeed::start(&cfg.camera_device, cfg.camera_resolution, cfg.camera_fps) {
            Ok(f) => Some(f),
            Err(e) => {
                log_line(format!("camera: unavailable, recording without overlay: {e}"));
                None
            }
        }
    } else {
        None
    };

    // Audio is captured in a mixer session at 48 kHz stereo; the AAC track is created even when
    // a device fails to open (the mixer then emits silence) when any source is enabled.
    let audio_rate: Option<u32> = if audio_cfg.any() { Some(audio::MIX_RATE) } else { None };

    let encoder = Encoder::new(
        &out_path,
        rect.w as u32,
        rect.h as u32,
        cfg.fps,
        cfg.bitrate_kbps * 1000,
        audio_rate,
    )?;

    let (tx, rx): (SyncSender<MediaMsg>, _) = sync_channel(8);
    let writer_stop = stop.clone();
    let out_for_writer = out_path.clone();
    let writer_handle = thread::Builder::new()
        .name("writer".into())
        .spawn(move || -> Result<()> {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let mut encoder = encoder;
            let mut first_error: Option<String> = None;
            while let Ok(msg) = rx.recv() {
                let res = match msg {
                    MediaMsg::Video { data, pts, dur } => encoder.write_video(&data, pts, dur),
                    MediaMsg::Audio { data, frames: f } => encoder.write_audio(&data, f),
                };
                if let Err(e) = res {
                    let s = format!("write failed: {e}");
                    log_line(format!("writer: {s}"));
                    if first_error.is_none() {
                        first_error = Some(s);
                    }
                    writer_stop.store(true, Ordering::Relaxed);
                }
            }
            if let Err(e) = encoder.finalize() {
                let s = format!("finalize failed: {e}");
                log_line(format!("writer: {s}"));
                if first_error.is_none() {
                    first_error = Some(s);
                }
            }
            match first_error {
                Some(e) => Err(format!("{}: {e}", out_for_writer.display()).into()),
                None => Ok(()),
            }
        })?;

    // Start audio only after encoder/writer are ready so it stays aligned with frame 0.
    let audio_session = if audio_cfg.any() {
        match audio::start_session(&audio_cfg, tx.clone(), stop.clone(), pause.clone()) {
            Ok(s) => Some(s),
            Err(e) => {
                log_line(format!("audio: session start failed: {e}"));
                None
            }
        }
    } else {
        None
    };

    // Mouse highlighter overlay is captured by WGC as part of the desktop; start it right before recording.
    let highlighter = if cfg.mouse_highlighter {
        let h = Highlighter::start(&cfg, rect);
        if h.is_none() {
            log_line("highlighter: unavailable, recording without highlights");
        }
        h
    } else {
        None
    };

    let fps = cfg.fps.max(1) as u64;
    let interval = Duration::from_secs_f64(1.0 / fps as f64);
    let frame_dur = (10_000_000i64 / fps as i64).max(1);
    let start = Instant::now();
    if let Ok(mut slot) = started_at.lock() {
        *slot = Some(start);
    }
    let mut paused_total = Duration::ZERO;
    let mut pause_started: Option<Instant> = None;
    let mut next_tick = Duration::ZERO; // effective (non-paused) time
    let mut frame_buf: Vec<u8> = Vec::new();
    let mut nv12_cache: Vec<u8> = Vec::new();
    let mut capture_err: Option<String> = None;

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if pause.load(Ordering::Relaxed) {
            if pause_started.is_none() {
                pause_started = Some(Instant::now());
            }
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        if let Some(ps) = pause_started.take() {
            paused_total += ps.elapsed();
        }
        let eff = start.elapsed().saturating_sub(paused_total);
        if let Some(max) = duration {
            if eff >= max {
                break;
            }
        }
        if eff < next_tick {
            let wait = (next_tick - eff).min(Duration::from_millis(5));
            thread::sleep(wait.max(Duration::from_millis(1)));
            continue;
        }

        match capture.capture(&mut frame_buf) {
            Ok(true) => {
                if let Some(feed) = &camera_feed {
                    if let Ok(guard) = feed.latest.lock() {
                        if let Some(cam) = guard.as_ref() {
                            crate::camera::composite(&mut frame_buf, rect.w as u32, rect.h as u32, &cfg, cam, rect);
                        }
                    }
                }
                nv12::bgra_to_nv12(
                    &frame_buf,
                    rect.w as usize,
                    rect.h as usize,
                    &mut nv12_cache,
                );
            }
            Ok(false) => {
                if nv12_cache.is_empty() {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
            }
            Err(e) => {
                log_line(format!("capture: failed: {e}"));
                capture_err = Some(e.to_string());
                break;
            }
        }

        let eff_now = start.elapsed().saturating_sub(paused_total);
        if let Some(max) = duration {
            if eff_now >= max {
                break;
            }
        }
        let pts = (eff_now.as_nanos() / 100) as i64;
        if tx
            .send(MediaMsg::Video {
                data: nv12_cache.clone(),
                pts,
                dur: frame_dur,
            })
            .is_err()
        {
            log_line("capture: writer channel closed");
            break;
        }
        frames.fetch_add(1, Ordering::Relaxed);
        next_tick += interval;
        let eff_after = start.elapsed().saturating_sub(paused_total);
        if next_tick < eff_after {
            next_tick = eff_after;
        }
    }

    stop.store(true, Ordering::Relaxed);
    if let Some(s) = audio_session {
        s.join();
    }
    drop(tx);
    let writer_result = writer_handle.join();
    drop(highlighter);
    drop(capture);
    drop(camera_feed);

    let writer_res: Result<()> = match writer_result {
        Ok(r) => r,
        Err(_) => Err("writer thread panicked".into()),
    };
    if let Some(e) = capture_err {
        if writer_res.is_ok() {
            return Err(e.into());
        }
        return writer_res;
    }
    writer_res
}
