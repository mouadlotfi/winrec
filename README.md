# winrec (`rec.exe`)

A lightweight ShareX-style screen recorder for Windows, written in Rust. No tray icon, no resident process: AutoHotkey runs `rec.exe` per action, the ShareX flows appear, the MP4 is saved, and the process exits.

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

One native executable (Win32, Direct2D/DirectWrite, Windows Graphics Capture, WASAPI, Media Foundation). No FFmpeg, Electron, .NET, or runtime installer.

## Install

Windows 10/11, no installer. Put `rec.exe` anywhere, e.g. `C:\Tools\rec\rec.exe`, and run it directly or from AutoHotkey v2:

```ahk
; Save as rec.ahk and run it. AHK only launches rec.exe; nothing stays resident.
+F9::Run '"C:\Tools\rec\rec.exe" toggle'   ; picker -> setup bar -> recording -> stop/save
+F10::Run '"C:\Tools\rec\rec.exe" full'     ; monitor under cursor -> setup bar -> recording
+F11::Run '"C:\Tools\rec\rec.exe" stop'     ; setup bar: cancel; recording: stop + save
+F12::Run '"C:\Tools\rec\rec.exe" pause'    ; pause/resume recording
+F8::Run '"C:\Tools\rec\rec.exe" abort'     ; discard active recording
```

## Usage

```
rec.exe toggle | full | stop | pause | abort

rec.exe record --region x,y,w,h [--fps 30] [--duration SECS]
               [--audio none|system|mic] [--bitrate-kbps N]
               [--out FILE.mp4] [--output-dir DIR] [--capture auto|wgc|gdi]
               [--no-cursor] [--primary] [--log FILE]
```

- **Region picker:** frozen desktop, window/control hover detection, drag or click to pick, magnifier; `Space` full desktop, `~` monitor, `Enter` confirm, `Esc`/right-click cancel.
- **Setup bar:** system audio + microphone with per-source gain, camera overlay, cursor, mouse highlighter, start delay, fixed duration, FPS/bitrate, bar layout.
- **Recording bar:** start/stop, pause/resume, restart, abort, optional countdown and labels; bar and border are hidden from the capture.
- Headless `record` ignores UI; `--skip-setup` skips the pre-recording bar; `stop`/`toggle`/`pause`/`abort` talk to an active session over IPC.
- Output defaults to `%USERPROFILE%\Videos\Recordings\rec-YYYYMMDD-HHMMSS.mp4`, log to `%TEMP%\winrec.log`.

## Settings

Optional `%USERPROFILE%\.config\rec\rec.ini` (a legacy `rec.ini` next to `rec.exe` is loaded as a fallback). The setup bar writes it on close; CLI flags override it per launch.

```ini
fps=30
bitrate_kbps=10000
output_dir=%USERPROFILE%\Videos\Recordings
capture=auto                 # auto | wgc | gdi
cursor=1
theme=dark                   # dark | light
show_before_recording=1
show_recording_timer=1
show_button_labels=0         # 0 = ShareX compact icon bar
start_delay_enabled=0
start_delay=3
fixed_duration_enabled=0
fixed_duration=3
system_audio=1
microphone=0
camera=0
mouse_highlighter=0
```

Audio devices, gains, camera layout/resolution/FPS and highlighter options are also stored there.

## Privacy and limits

- No network, no telemetry, no installer. Reads `rec.ini`, writes the MP4, the log and `rec.ini`.
- Windows only. Not ShareX: no tray menu, uploaders/history, image editor, annotations, GIF/FFmpeg mode, or localization.
- Protected content (DRM, exclusive fullscreen) can capture black. WGC on Windows 10 shows the OS yellow capture border on screen (never in the MP4); use `--capture gdi` to avoid it.
- Multi-monitor mixed-DPI geometry, real cameras and real microphones were not verified on hardware.
- Not affiliated with ShareX. UI strings, geometry, theme tokens and icons derive from ShareX (GPL-3.0).

See [LICENSE](LICENSE) for GPL-3.0 terms.
