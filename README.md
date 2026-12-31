# winrec (`rec.exe`)

A screen recorder for Windows, written in Rust, with the flow and look of ShareX. Each command runs `rec.exe`, saves the MP4 and exits, so nothing sits in the tray.

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

![winrec flow: pick a region, adjust settings, record](docs/demo.gif)

One native executable built on Win32, Direct2D/DirectWrite, Windows Graphics Capture, WASAPI and Media Foundation. No FFmpeg, Electron, .NET, or runtime installer.

## Install

Windows 10/11. There is no installer. Drop `rec.exe` anywhere, for example `C:\Tools\rec\rec.exe`, and run it from a terminal or bind its commands to hotkeys.

## Usage

```
rec.exe toggle | full | stop | pause | abort

rec.exe record --region x,y,w,h [--fps 30] [--duration SECS]
               [--audio none|system|mic] [--bitrate-kbps N]
               [--out FILE.mp4] [--output-dir DIR] [--capture auto|wgc|gdi]
               [--no-cursor] [--primary] [--log FILE]
```

- Region picker. Freezes the desktop, highlights the window or control under the cursor, and shows a magnifier. Drag or click to pick. `Space` selects the full desktop, `~` the monitor under the cursor, `Enter` confirms, `Esc` or right-click cancels.
- Setup bar. Controls system audio and microphone with per-source gain, camera overlay, cursor, mouse highlighter, start delay, fixed duration, FPS and bitrate, and bar layout.
- Recording bar. Start, stop, pause, restart, abort, plus optional countdown and labels. Neither the bar nor the border appears in the MP4.
- The headless `record` command ignores the UI. `--skip-setup` skips the setup bar before recording. `stop`, `toggle`, `pause` and `abort` talk to an active session over IPC.
- Output defaults to `%USERPROFILE%\Videos\Recordings\rec-YYYYMMDD-HHMMSS.mp4` and the log to `%TEMP%\winrec.log`.

### AutoHotkey (optional)

If you want global hotkeys, `scripts/rec.ahk` binds the commands with AutoHotkey v2. Adjust the path to `rec.exe` and run the script. AHK only launches `rec.exe`; nothing stays resident.

```ahk
+F9::Run '"C:\Tools\rec\rec.exe" toggle'   ; picker -> setup bar -> recording -> stop/save
+F10::Run '"C:\Tools\rec\rec.exe" full'     ; monitor under cursor -> setup bar -> recording
+F11::Run '"C:\Tools\rec\rec.exe" stop'     ; setup bar: cancel; recording: stop + save
+F12::Run '"C:\Tools\rec\rec.exe" pause'    ; pause/resume recording
+F8::Run '"C:\Tools\rec\rec.exe" abort'     ; discard active recording
```

## Settings

Settings live in `%USERPROFILE%\.config\rec\rec.ini`. A legacy `rec.ini` next to `rec.exe` is loaded as a fallback. The setup bar writes the file on close, and CLI flags override it per launch.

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

Audio devices, gains, camera layout, resolution, FPS and highlighter options live here too.

## Privacy and limits

- No network, no telemetry, no installer. It reads `rec.ini` and writes the MP4, the log and `rec.ini`.
- Windows only. This is not ShareX: there is no tray menu, no uploaders or history, no image editor, annotations, GIF mode, FFmpeg mode or localization.
- Protected content such as DRM video and exclusive fullscreen may record black. On Windows 10, WGC shows the OS yellow capture border on screen, never in the MP4. Pass `--capture gdi` to avoid the border.
- Mixed-DPI multi-monitor setups, real cameras and real microphones have not been tested on hardware.
- Not affiliated with ShareX. UI strings, geometry, theme tokens and icons come from ShareX (GPL-3.0).

See [LICENSE](LICENSE) for GPL-3.0 terms.
