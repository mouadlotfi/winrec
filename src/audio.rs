// WASAPI audio capture: system loopback and microphone, optional mixing at 48 kHz stereo.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{GUID, IUnknown, PCWSTR};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_PCM;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::*;

use crate::{log_line, MediaMsg};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub const MIX_RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioSource {
    None,
    System,
    Mic,
}

#[derive(Clone, Debug)]
pub struct AudioConfig {
    pub system: bool,
    pub system_device: String,
    pub system_gain: f32,
    pub mic: bool,
    pub mic_device: String,
    pub mic_gain: f32,
}

impl AudioConfig {
    pub fn any(&self) -> bool {
        self.system || self.mic
    }
    pub fn describe(&self) -> String {
        let mut v = Vec::new();
        if self.system {
            v.push(format!("system(gain={:.2},dev={})", self.system_gain, if self.system_device.is_empty() { "default" } else { &self.system_device }));
        }
        if self.mic {
            v.push(format!("mic(gain={:.2},dev={})", self.mic_gain, if self.mic_device.is_empty() { "default" } else { &self.mic_device }));
        }
        if v.is_empty() { "none".to_string() } else { v.join(" + ") }
    }
}

struct SourceClient {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    rate: u32,
    channels: usize,
    is_float: bool,
    bits: u16,
    block_align: usize,
    gain: f32,
    label: &'static str,
}

// Opened on the capture thread and never shared.
unsafe impl Send for SourceClient {}

impl SourceClient {
    fn open(render: bool, device_id: &str, gain: f32, label: &'static str) -> Result<Self> {
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None::<&IUnknown>, CLSCTX_ALL)?;
            let flow = if render { eRender } else { eCapture };
            let device = if device_id.is_empty() {
                enumerator.GetDefaultAudioEndpoint(flow, eConsole)?
            } else {
                let wide: Vec<u16> = device_id.encode_utf16().chain(std::iter::once(0)).collect();
                enumerator.GetDevice(PCWSTR(wide.as_ptr()))?
            };
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let mix = client.GetMixFormat()?;
            if mix.is_null() {
                return Err("GetMixFormat returned null".into());
            }
            let fmt = *mix;
            let format_tag = fmt.wFormatTag;
            let channels = fmt.nChannels;
            let sample_rate = fmt.nSamplesPerSec;
            let bits = fmt.wBitsPerSample;
            let block_align = fmt.nBlockAlign;
            let mut is_float = format_tag == 3;
            if format_tag == 0xFFFE {
                let ext = mix as *const WAVEFORMATEXTENSIBLE;
                let sub: GUID = std::ptr::read_unaligned(std::ptr::addr_of!((*ext).SubFormat));
                is_float = sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
                if sub != KSDATAFORMAT_SUBTYPE_PCM && !is_float {
                    CoTaskMemFree(Some(mix as *const core::ffi::c_void));
                    return Err("unsupported audio subformat".into());
                }
            }
            let flags = if render { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
            let init_res = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, mix, None);
            CoTaskMemFree(Some(mix as *const core::ffi::c_void));
            init_res?;
            let capture: IAudioCaptureClient = client.GetService()?;
            log_line(format!(
                "audio[{label}]: opened rate={sample_rate} channels={channels} bits={bits} float={is_float} block={block_align} gain={gain:.2} device={}",
                if device_id.is_empty() { "default" } else { device_id }
            ));
            Ok(Self { client, capture, rate: sample_rate, channels: channels as usize, is_float, bits, block_align: block_align as usize, gain, label })
        }
    }

    fn start(&self) -> Result<()> {
        unsafe { self.client.Start()? };
        Ok(())
    }

    fn stop(&self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }

    fn drain(&self) {
        loop {
            let packet = match unsafe { self.capture.GetNextPacketSize() } {
                Ok(p) => p,
                Err(_) => return,
            };
            if packet == 0 {
                return;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            if unsafe { self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }.is_err() {
                return;
            }
            let _ = unsafe { self.capture.ReleaseBuffer(frames) };
        }
    }

    /// Converts a device packet into stereo f32 at MIX_RATE using the streaming resampler.
    fn read_packets(&self, resampler: &mut Resampler) -> Option<Vec<f32>> {
        let mut out = Vec::new();
        let mut got = false;
        loop {
            let packet = match unsafe { self.capture.GetNextPacketSize() } {
                Ok(p) => p,
                Err(e) => {
                    log_line(format!("audio[{}]: GetNextPacketSize failed: {e}", self.label));
                    break;
                }
            };
            if packet == 0 {
                break;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            if unsafe { self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }.is_err() {
                break;
            }
            let input = self.convert(data, frames, flags);
            let _ = unsafe { self.capture.ReleaseBuffer(frames) };
            if frames > 0 {
                got = true;
                resampler.push(&input, self.rate, &mut out);
            }
        }
        if got { Some(out) } else { None }
    }

    fn convert(&self, data: *mut u8, frames: u32, flags: u32) -> Vec<(f32, f32)> {
        let n = frames as usize;
        let mut out = vec![(0.0f32, 0.0f32); n];
        if (flags & 2) != 0 || data.is_null() || self.block_align == 0 {
            return out;
        }
        let src = unsafe { std::slice::from_raw_parts(data, n * self.block_align) };
        let ch = self.channels.max(1);
        let bps = (self.bits / 8) as usize;
        let fb = self.block_align;
        for i in 0..n {
            let base = i * fb;
            let read = |c: usize| -> f32 {
                let off = base + c.min(ch - 1) * bps;
                if off + bps > src.len() {
                    return 0.0;
                }
                let v = if self.is_float && self.bits == 32 {
                    f32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
                } else {
                    match self.bits {
                        16 => i16::from_le_bytes([src[off], src[off + 1]]) as f32 / 32768.0,
                        32 => i32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]]) as f32 / 2147483648.0,
                        24 => {
                            let u = (src[off] as i32) | ((src[off + 1] as i32) << 8) | ((src[off + 2] as i32) << 16);
                            let s = (u << 8) >> 8;
                            s as f32 / 8388608.0
                        }
                        8 => (src[off] as f32 - 128.0) / 128.0,
                        _ => 0.0,
                    }
                };
                (v.clamp(-1.0, 1.0)) * self.gain
            };
            let l = read(0);
            let r = if ch >= 2 { read(1) } else { l };
            out[i] = (l, r);
        }
        out
    }
}

struct Resampler {
    pending: Vec<(f32, f32)>,
    pos: f64,
    ratio: f64,
}

impl Resampler {
    fn new(src_rate: u32) -> Self {
        Self { pending: Vec::with_capacity(4096), pos: 0.0, ratio: src_rate as f64 / MIX_RATE as f64 }
    }
    fn push(&mut self, input: &[(f32, f32)], src_rate: u32, out: &mut Vec<f32>) {
        if (self.ratio - src_rate as f64 / MIX_RATE as f64).abs() > 1e-9 {
            self.ratio = src_rate as f64 / MIX_RATE as f64;
        }
        self.pending.extend_from_slice(input);
        if self.pending.len() < 2 {
            return;
        }
        loop {
            let i = self.pos.floor() as usize;
            if i + 1 >= self.pending.len() {
                break;
            }
            let f = (self.pos - i as f64) as f32;
            let a = self.pending[i];
            let b = self.pending[i + 1];
            out.push(a.0 + (b.0 - a.0) * f);
            out.push(a.1 + (b.1 - a.1) * f);
            self.pos += self.ratio;
        }
        let drop_n = self.pos.floor() as usize;
        if drop_n > 0 {
            let keep_from = drop_n.min(self.pending.len().saturating_sub(1));
            self.pending.drain(0..keep_from);
            self.pos -= keep_from as f64;
        }
    }
}

fn source_worker(render: bool, device_id: String, gain: f32, label: &'static str, queue: Arc<Mutex<Vec<f32>>>, stop: Arc<AtomicBool>, pause: Arc<AtomicBool>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let client = match SourceClient::open(render, &device_id, gain, label) {
        Ok(c) => c,
        Err(e) => {
            log_line(format!("audio[{label}]: open failed: {e}"));
            return;
        }
    };
    if let Err(e) = client.start() {
        log_line(format!("audio[{label}]: start failed: {e}"));
        return;
    }
    let mut resampler = Resampler::new(client.rate);
    let mut last_emit = Instant::now();
    let mut packets: u64 = 0;
    let mut emitted_frames: u64 = 0;
    while !stop.load(Ordering::Relaxed) {
        if pause.load(Ordering::Relaxed) {
            client.drain();
            resampler.pending.clear();
            resampler.pos = 0.0;
            last_emit = Instant::now();
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        if let Some(samples) = client.read_packets(&mut resampler) {
            if !samples.is_empty() {
                let frames = samples.len() / 2;
                packets += 1;
                emitted_frames += frames as u64;
                if let Ok(mut q) = queue.lock() {
                    if q.len() < 2 * MIX_RATE as usize * 2 {
                        q.extend_from_slice(&samples);
                    }
                }
                last_emit = Instant::now();
            }
        } else {
            // No packets: emit silence so the track stays continuous (loopback is idle when nothing plays).
            let gap = last_emit.elapsed();
            if gap >= Duration::from_millis(50) {
                let frames = (gap.as_secs_f64() * MIX_RATE as f64).round() as usize;
                if frames > 0 {
                    emitted_frames += frames as u64;
                    if let Ok(mut q) = queue.lock() {
                        let new_len = q.len() + frames * 2;
                        q.resize(new_len, 0.0);
                    }
                }
                last_emit = Instant::now();
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    client.stop();
    log_line(format!(
        "audio[{label}]: stopped packets={} frames={} samples={:.2}s",
        packets,
        emitted_frames,
        emitted_frames as f64 / MIX_RATE as f64
    ));
}

pub struct AudioSession {
    mixer: JoinHandle<()>,
    sources: Vec<JoinHandle<()>>,
}

impl AudioSession {
    pub fn join(self) {
        let _ = self.mixer.join();
        for h in self.sources {
            let _ = h.join();
        }
    }
}

/// Starts the enabled audio sources and a mixer that emits 48 kHz stereo PCM16 to the writer.
pub fn start_session(cfg: &AudioConfig, tx: SyncSender<MediaMsg>, stop: Arc<AtomicBool>, pause: Arc<AtomicBool>) -> Result<AudioSession> {
    let mut queues: Vec<Arc<Mutex<Vec<f32>>>> = Vec::new();
    let mut sources: Vec<(bool, String, f32, &'static str)> = Vec::new();
    if cfg.system {
        sources.push((true, cfg.system_device.clone(), cfg.system_gain, "System"));
    }
    if cfg.mic {
        sources.push((false, cfg.mic_device.clone(), cfg.mic_gain, "Mic"));
    }
    log_line(format!("audio: start {}", cfg.describe()));
    let mut handles = Vec::new();
    for (render, dev, gain, label) in sources {
        let queue = Arc::new(Mutex::new(Vec::<f32>::new()));
        queues.push(queue.clone());
        let stop2 = stop.clone();
        let pause2 = pause.clone();
        let name = format!("audio-{label}");
        let h = thread::Builder::new().name(name).spawn(move || {
            source_worker(render, dev, gain, label, queue, stop2, pause2);
        })?;
        handles.push(h);
    }
    let mixer_stop = stop.clone();
    let mixer = thread::Builder::new().name("audio-mix".into()).spawn(move || {
        let mut total_frames: u64 = 0;
        let mut last_out = Instant::now();
        while !mixer_stop.load(Ordering::Relaxed) {
            if pause.load(Ordering::Relaxed) {
                last_out = Instant::now();
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            // Take all queued frames from each source; overlap them additively.
            let mut taken: Vec<Vec<f32>> = Vec::with_capacity(queues.len());
            let mut frames_max = 0usize;
            for q in &queues {
                let data = if let Ok(mut g) = q.lock() {
                    std::mem::take(&mut *g)
                } else {
                    Vec::new()
                };
                frames_max = frames_max.max(data.len() / 2);
                taken.push(data);
            }
            if frames_max == 0 {
                // If all sources are silent at the producer level, keep the AAC track alive.
                if last_out.elapsed() >= Duration::from_millis(300) {
                    frames_max = MIX_RATE as usize / 10;
                } else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
            }
            frames_max = frames_max.min(MIX_RATE as usize);
            let mut pcm = vec![0u8; frames_max * 4];
            for i in 0..frames_max {
                let mut l = 0.0f32;
                let mut r = 0.0f32;
                for data in &taken {
                    if i * 2 + 1 < data.len() {
                        l += data[i * 2];
                        r += data[i * 2 + 1];
                    }
                }
                let li = (l.clamp(-1.0, 1.0) * 32767.0) as i16;
                let ri = (r.clamp(-1.0, 1.0) * 32767.0) as i16;
                pcm[i * 4..i * 4 + 2].copy_from_slice(&li.to_le_bytes());
                pcm[i * 4 + 2..i * 4 + 4].copy_from_slice(&ri.to_le_bytes());
            }
            total_frames += frames_max as u64;
            if tx.send(MediaMsg::Audio { data: pcm, frames: frames_max as u32 }).is_err() {
                break;
            }
            last_out = Instant::now();
        }
        log_line(format!("audio: mixer stopped frames={} samples={:.2}s", total_frames, total_frames as f64 / MIX_RATE as f64));
    })?;
    Ok(AudioSession { mixer, sources: handles })
}
