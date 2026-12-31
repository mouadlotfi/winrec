# winrec (`rec.exe`)

A lightweight ShareX-style screen recorder for Windows, written in Rust. No tray icon, no main window, no resident process: AutoHotkey launches `rec.exe` per action, the ShareX flows/copy/icons appear, the MP4 is saved, and the process exits.

- **One native executable** (Rust + Win32 + Direct2D/DirectWrite + Windows Graphics Capture + WASAPI + Media Foundation). No FFmpeg, Electron, .NET, or runtime installer.
- **Licensing:** GPL-3.0 (see `LICENSE`). UI strings, geometry, theme tokens and Modern SVG icons are derived from ShareX (GPL-3.0). This is an independent recorder, not an official ShareX build or full ShareX replacement.

## ShareX recording flow replicated

1. **Region picker** (`ShareX - Region capture`)
   - Frozen desktop screenshot (WGC on one monitor, GDI fallback) dimmed 20%; never an opaque black window.
   - Window/control hover detection: click a hovered window/control to pick it, or drag a rectangle (quick capture on release; minimum 5 px).
   - Magnifier (150 DIP circle, pixel grid, edge-replicated zoom), pointer info pill (`X: … Y: …`), selection info pill (`X … Y … W … H`).
   - `Space` full desktop, `~` monitor under pointer, `Enter` complete selection/window, arrow keys nudge cursor (Shift = 10 px), Shift-drag square, Delete clears, right-click cancels (or cancels current drag), Esc cancels.
   - Mouse wheel resizes magnifier (Ctrl+wheel changes zoom pixel count; shrinking below minimum hides it).
   - Magnifier position, magnifier/HUD styling and ant-dashed selection follow ShareX's region capture overlay.

2. **Pre-recording bar** (`Built-in screen recorder`)
   - ShareX layout: drag grip, red **Record**, **Start delay** (Off / 1–5 s, split menu), **System audio**, **Microphone**, **Camera**, **Cursor**, **Mouse highlighter**, **Options**, close.
   - Default is icon-only with tooltips (labels mode adds names + On/Off, like ShareX's "Show recording toolbar button labels").
   - Panels: audio device + refresh + recording volume slider (0–400%, 5% snap); camera device with layout preview, shape, placement, width %, margin, resolution, FPS; mouse highlighter options; Options tabs (Recording: FPS, bitrate kbps, fixed duration + seconds; Bar: show recorder bar, show timer, show button labels).
   - Unavailable enabled source shows the ShareX error text (`Unavailable output device`, `Unavailable microphone`, `Camera unavailable`) and disables Record. Panel closes on repeated click or Esc; next Esc cancels the bar.
   - Goldenrod dashed border around the selected region. Settings persist to `%USERPROFILE%\.config\rec\rec.ini` after closing the bar.
   - All controls are functional: system loopback + microphone are captured independently, mixed and resampled to 48 kHz stereo with per-source gain; camera frames are captured with Media Foundation and composited into the recording (rectangle/circle, corner, width %, margin); the mouse highlighter draws click highlights on the recording (circle or ripple).

3. **Recording bar** (`ShareX - Screen recording`, ShareX `ScreenRecordWindow` layout)
   - Default compact width **277 DIP** (timer + four 40 px icon buttons separated by 1 px; tooltips); with button labels **461 DIP**. Timer can be hidden. Abort confirmation uses the full 461 DIP layout.
   - Timer segment (112 DIP) with 8 px status dot (goldenrod waiting/paused, red recording), mono `mm:ss:ff` timer; timer drag handle moves the bar + capture region while waiting.
   - Buttons: **Start/Stop**, **Pause/Resume**, **Restart**, **Abort** with ShareX labels/icons/tooltips/states: Waiting/preparing, start-delay countdown, Working, Recording, Paused, Abort confirmation. Recording auto-starts after the setup bar (with optional countdown); fixed duration shows a countdown and auto-stops; Restart discards the current take and starts over (countdown applies again); Abort asks inline only when `ask_confirmation_on_abort` is enabled (default off, like ShareX). External `abort`/CLI abort discards immediately.
   - Bar is placed below the region when there is room, otherwise above, 3 physical px gap; border is 1 px outside the region with ShareX's dark dashed backdrop + accent dashes (goldenrod/red).
   - Bar and border are excluded from capture (`WDA_EXCLUDEFROMCAPTURE`), so they never appear in the MP4.
   - No tray icon/menu and no resident process (intentional constraint). ShareX's tray-only encoding progress is omitted; encoding happens after the bar closes.

## Usage

Put `rec.exe` anywhere, e.g. `C:\Tools\rec\rec.exe`.

```
rec.exe toggle              # picker -> setup bar -> recording (idle: start/pick)
                            # active: picker cancels; setup bar records; record bar start/stop
rec.exe full                # monitor under cursor -> setup bar -> recording
rec.exe stop                # setup bar: cancel; recording: stop + save; picker: cancel
rec.exe pause               # recording: toggle pause/resume
rec.exe abort               # discard active recording immediately (or cancel picker/setup)

rec.exe record --region x,y,w,h [--fps 30] [--duration SECS]
               [--audio none|system|mic] [--bitrate MBPS] [--bitrate-kbps N]
               [--out FILE.mp4] [--output-dir DIR] [--capture auto|wgc|gdi]
               [--no-cursor] [--primary] [--log FILE]
```

UI-flow options: `--skip-setup` (do not show the pre-recording bar), `--labels`, `--no-timer`, `--ask-abort`, `--delay SECS`, `--fixed-duration SECS`, `--output-dir DIR`/`--dir DIR`, `--debug-ui-capture` (test-only: lets screen-capture tools see the bars/border).

- Output default: `%USERPROFILE%\Videos\Recordings\rec-YYYYMMDD-HHMMSS.mp4`; `--output-dir` / `rec.ini output_dir` change it. `--out` is exact path for headless `record`.
- Default log `%TEMP%\winrec.log`; override `--log`.
- `record` is headless (no UI) for scripts/tests.

### AutoHotkey (v2)

```ahk
; Save as rec.ahk and run it. No resident recorder process; AHK only launches rec.exe.
+F9::Run '"C:\Tools\rec\rec.exe" toggle'   ; picker -> setup bar -> recording -> stop/save
+F10::Run '"C:\Tools\rec\rec.exe" full'     ; monitor under cursor -> setup bar -> recording
+F11::Run '"C:\Tools\rec\rec.exe" stop'     ; setup bar: cancel; recording: stop + save
+F12::Run '"C:\Tools\rec\rec.exe" pause'    ; pause/resume recording
+F8::Run '"C:\Tools\rec\rec.exe" abort'     ; discard active recording
```

### `rec.ini` (optional, `%USERPROFILE%\.config\rec\rec.ini`)

Values below are defaults unless noted. The setup bar writes these back when it closes. If the new file does not exist yet, a legacy `rec.ini` next to `rec.exe` is loaded as a fallback; the next setup-bar close writes the new location and leaves the old file untouched.

```ini
fps=30
bitrate_kbps=10000
output_dir=%USERPROFILE%\Videos\Recordings
capture=auto                 # auto | wgc | gdi
cursor=1
theme=dark                   # dark | light
show_before_recording=1      # 0 skips the pre-recording bar
show_recording_timer=1
show_button_labels=0         # 0 = ShareX compact icon bar
ask_confirmation_on_abort=0
start_delay_enabled=0
start_delay=3
fixed_duration_enabled=0
fixed_duration=3

system_audio=1
system_audio_device=         # empty = default output device
system_audio_gain=1.00       # 0..4 (0..400%)
microphone=0
microphone_device=         # empty = default microphone
microphone_gain=1.00
camera=0
camera_device=             # empty = first available camera
camera_resolution=1        # 0=640x480, 1=1280x720, 2=1920x1080
camera_fps=30
camera_position=3          # 0=top-left, 1=top-right, 2=bottom-left, 3=bottom-right
camera_shape=0             # 0=rectangle, 1=circle
camera_width_percent=20
camera_margin=20

mouse_highlighter=0
hl_mode=0                  # 0=circle, 1=ripple
hl_primary=1
hl_secondary=1
hl_middle=0
hl_primary_color=FFFF3B30
hl_secondary_color=FF34C759
hl_middle_color=FFFFCC00
hl_always_color=FFFF3B30
hl_radius=40
hl_fade_delay=300
hl_fade_duration=500
hl_ripple_size=100
hl_ripple_intensity=0.80
hl_ripple_duration=500
hl_follow_cursor=0
hl_auto_activate=0
```

CLI flags override `rec.ini` for that launch. `--audio` is a shortcut that sets the system/microphone flags.

## Build

### Windows (native)

```powershell
cargo build --release
# target\release\rec.exe
```

### Linux cross-compile

```bash
sudo apt-get update
sudo apt-get install -y gcc-mingw-w64-x86-64 binutils-mingw-w64-x86-64
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
# target/x86_64-pc-windows-gnu/release/rec.exe
```

In this workspace `scripts/build.sh` does the same with `rust-lld` and MinGW import libraries. `scripts/gen_icons.py <ShareX.Icons/Modern> src/icons_gen.rs` regenerates the embedded icon geometry from ShareX (GPL-3.0).

Dependencies: `windows` 0.62.2 (Win32/Direct2D/DirectWrite/Media Foundation/WASAPI/DWM), `windows-capture` 2.0.1, `windows-numerics` 0.3.1.

## Architecture

| Part | Implementation |
|------|----------------|
| UI rendering | Direct2D + DirectWrite. Layered windows (D2D DC render target → `UpdateLayeredWindow`) for bars, panels, popups and tooltips; a Direct2D HWND target for the frozen-screenshot picker. Per-monitor DPI scaling. |
| Icons | ShareX Modern SVG icons converted to D2D line geometries at build time by `scripts/gen_icons.py`; the "off" variants reproduce ShareX's diagonal mask gap using the button background. |
| Picker | `src/picker.rs`: WGC/GDI frozen screenshot, window/control enumeration (DWM extended frame bounds, cloaked/tool/NOACTIVATE exclusion, child controls), magnifier texture with D2D ellipse layer clip, HUD panels, quick-capture selection. |
| Setup bar | `src/setupbar.rs`: manual hit-testing over per-frame layout; controls, tabs, combo dropdowns (`src/popup.rs`), sliders, numeric fields (click + type), checkboxes, tooltips (`src/tip.rs`). |
| Recorder bar | `src/recordbar.rs`: ShareX state machine, timer/countdown, worker orchestration, IPC events (`Local\winrec_mutex_v2`, `toggle`, `stop`, `pause`, `abort`), region drag while waiting. |
| Capture | `src/capture.rs`: `windows-capture` WGC BGRA8 monitor capture cropped to the region (cursor included), GDI fallback. |
| Encode | `src/nv12.rs` BGRA→NV12; `src/encoder.rs` Media Foundation SinkWriter H.264 (bitrate kbps) + AAC. |
| Audio | `src/audio.rs`: per-source WASAPI capture threads, linear resampling to 48 kHz stereo, gain, additive mix, loopback silence filler, pause drain; optional AAC track. Device enumeration in `src/devices.rs`. |
| Camera | `src/camera.rs`: Media Foundation device enumeration/source reader (NV12/YUY2/RGB32), CPU compositing into the captured BGRA frame. |
| Mouse highlighter | `src/highlighter.rs`: click-through layered overlay over the recording region, captured by WGC; circle/ripple modes, colors, intensity, fades, crosshairs, follow-cursor. |

## Scope / notes

- Not replicated: ShareX main window, tray icon/menu, task settings windows, uploaders/history, image editor, GIF/FFmpeg mode, annotations inside the picker, full ShareX localization (English only). The picker window does not show ShareX's annotation toolbar because ShareX disables annotations when starting a screen recording.
- Mouse-highlighter `hl_auto_activate` is stored but has no effect outside a recording session (there is no resident highlighter process).
- Multi-monitor mixed-DPI picker/bar geometry is implemented from ShareX's formulas, but was only tested on the single-monitor VM. The frozen picker screenshot uses WGC for a capture contained in one monitor; virtual-desktop snapshots spanning monitors fall back to GDI.
- WGC on Windows 10 cannot disable the OS yellow capture border (screen-only, never in the MP4); Windows 11 uses borderless WGC automatically. Use `--capture gdi` if you need no yellow border on Windows 10 (at the risk of the original GDI black-capture issue).
- Protected content/DRM/exclusive fullscreen can still capture black with any API.
- No network, no telemetry, no installer. Process reads `%USERPROFILE%\.config\rec\rec.ini` and writes the MP4, the log, and `rec.ini` (when the setup bar closes).

See [TESTING.md](TESTING.md) for verification status and artifacts.
