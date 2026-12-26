# Camerino

Camerino is a lightweight, OBS-like screen capture, scene composition, recording and streaming application built for this machine (CachyOS, niri/Wayland, PipeWire, Intel UHD + NVIDIA GTX 1650 Mobile). It is an independent project: it shares no code with OBS Studio.

- Native Rust + GTK4/libadwaita UI.
- Own OpenGL/EGL compositor on the NVIDIA render node.
- Monitor/window capture through `xdg-desktop-portal` ScreenCast + PipeWire; cameras and audio directly through PipeWire, with camera formats and controls queried and applied through V4L2 ioctls.
- Browser sources through WPE WebKit with an application-owned WPE Platform implementation.
- Stream and Recording video encoding runs in-process through NVENC (`libnvidia-encode` + CUDA) or x264 (`libx264`) behind C shims; Stream and Recording audio encoding, the fragmented MP4 muxer, the RTMP(S) connection and FLV tags also run in-process (`libfdk-aac` and Camerino's own muxer). No output path spawns `ffmpeg`; the system `ffmpeg` process remains only for Media/Stinger decoding and probes (and tests). Stream keys never enter child process arguments or environment.
- Single instance with a local CLI control socket, named profiles, Studio Mode, transitions (cut, fade, slide, random, stinger), audio mixer with reorderable filters, and a StatusNotifierItem tray icon.

Design vocabulary and decisions live in [GLOSSARY.md](GLOSSARY.md) and [docs/adr/](docs/adr/).

## Footprint

Measured on the target machine with the release build:

- Binary: ~7.1 MiB (`target/release/camerino`).
- Idle GUI (no Browser/Media sources): ~70 MB PSS (`/proc/<pid>/smaps_rollup`; RSS is ~165 MB because shared NVIDIA/GTK libraries are counted in full per process).
- 1080p60 NVENC recording with a static scene: ~7 % of total CPU on the 12-thread i5-11400H (Camerino, previously including its `ffmpeg` child).

## Requirements

Runtime and build dependencies (already present on the target CachyOS install):

- Rust/Cargo, C compiler, `pkg-config`
- GTK4, libadwaita, GLib/GIO
- A Secret Service provider for the Stream Key (for example `gnome-keyring`, exposing `org.freedesktop.secrets` on the session bus)
- PipeWire (`libpipewire-0.3`, `libspa-0.2`), `pactl`, `paplay`
- EGL/GLES2, GBM, NVIDIA driver
- WPE WebKit 2.54 (`wpe-webkit-2.0`, `wpe-platform-2.0`)
- RNNoise (`librnnoise`), `libfdk-aac` (`pkg-config fdk-aac`), cairo, pangocairo, gdk-pixbuf
- NVIDIA driver encode/CUDA libraries (`libnvidia-encode`, `libcuda`) with `ffnvcodec` headers (`pkg-config ffnvcodec`), and `x264` headers/library (`x264.h`, `pkg-config x264`)
- `ffmpeg`/`ffprobe` (Media/Stinger decoding, probes and test validation)
- `xdg-desktop-portal-gnome` (ScreenCast picker), `notify-send` (libnotify)

## Build and install

```sh
cargo build --release
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Install for the current user:

```sh
install -Dm755 target/release/camerino ~/.local/bin/camerino
install -Dm644 assets/camerino.desktop ~/.local/share/applications/io.github.camerino.Camerino.desktop
install -Dm644 assets/icons/hicolor/scalable/apps/camerino.svg \
  ~/.local/share/icons/hicolor/scalable/apps/camerino.svg
```

Make sure `~/.local/bin` is in `PATH`. The desktop entry uses `Exec=camerino` and `Icon=camerino`.

## Configuration

Global settings live in `~/.config/camerino/config.toml`:

```toml
active_profile = "default"
on_window_close = "background" # "background" or "quit"
confirm_stream_start = true # ask for confirmation before starting a Stream
confirm_stream_stop = true # ask for confirmation before stopping a Stream

[preview]
enabled = true # render the on-screen Canvas preview in the GUI
max_width = 480 # maximum Canvas preview render width in pixels
max_height = 300 # maximum Canvas preview render height in pixels
fps = 30 # maximum preview refresh rate in frames per second

[tray]
always = true # keep the tray icon visible while Camerino is running
headless = true # show the tray icon for headless instances when always = false

[snapping]
enabled = true # snap Source Placements while dragging on the canvas
snap_to_canvas = true # snap to Canvas edges and center
snap_to_placements = true # snap to other visible Source Placements' edges and centers
distance_px = 8 # snap threshold in screen pixels (1-32)
```

`confirm_stream_start` is also available in **Preferences** as **Confirm before starting streaming**, and `confirm_stream_stop` as **Confirm before stopping streaming**. Both default to `true`, including for existing configs that omit the keys, and are independent of each other. When enabled, every attempt to start or stop a Stream from the Header, Tray Icon or CLI shows a confirmation dialog; when disabled, the action happens immediately from every entry point without showing the window. `quit` and `on_window_close = "quit"` always stop an active Stream without asking.

`tray.always` is also available in **Preferences** as **Always show tray icon**.

`[preview]` (`max_width`/`max_height`, Preferences: **Preview** → **Max width (px)** / **Max height (px)**) is a global setting for the Preview and Program panes in Studio Mode and for the single Canvas outside Studio Mode. The Canvas is scaled to fit inside that box while preserving its aspect ratio, never larger than the Canvas itself, with even resulting dimensions. Missing keys default to 480×300; values are clamped to 160–1920 × 90–1080. `fps` (default `30`, Preferences: **Preview** → **Max FPS**) sets the maximum preview refresh rate; the Preferences control allows up to the current monitor's refresh rate, loaded values are clamped to 1–240, and the effective rate is the minimum of `fps` and the window monitor's refresh rate (60 Hz when unknown), independent of the Canvas frame rate outside Transitions. While a Transition is active, preview presentation briefly follows GTK's frame clock (the monitor refresh rate) instead of `fps`, so short Transitions do not show only a few coarse frames and stay synchronized with the compositor. Preview and Program panes are presented zero-copy through opaque DMA-BUF textures with `GtkGraphicsOffload` when GTK's GL renderer supports it; Camerino snaps the picture rectangle to the monitor's device-pixel grid so offload works at fractional scales, and GTK automatically falls back to normal GSK rendering or CPU readback when offload or DMA-BUF presentation is unavailable. Changes apply immediately on **Apply**, even while a Recording or Stream is active, and do not alter the Canvas or Outputs. `enabled` (default `true`, Preferences: **Preview** → **Enable Canvas preview**, and the eye toggle in the HeaderBar) controls the on-screen preview in the single Canvas and in both Studio Mode panes. When disabled, Camerino skips rendering, reading back and uploading preview textures while sources, capture, audio, Transitions and Outputs keep running; each pane shows a neutral placeholder with **Preview disabled** and an **Enable preview** button that reactivates and saves the setting immediately, and canvas selection overlays and dragging/resizing are disabled until the preview is re-enabled. Max width/height/FPS stay editable and retain their values while disabled.

`[snapping]` (Preferences: **Snapping**) controls canvas snapping when moving or resizing a Source Placement with the pointer: the selected placement's edges and center (or the dragged right/bottom edge while resizing) snap to the Canvas edges and center and to the edges and centers of the other visible Source Placements in the scene, using their Bounds box when Bounds is active. `enabled`, `snap_to_canvas` and `snap_to_placements` default to `true`; `distance_px` is the snap threshold in screen pixels, defaults to 8 and is clamped to 1–32 on load and on **Apply**. Holding `Ctrl` during a drag inverts the effective state for that gesture (disabling it when enabled, enabling it when disabled). Temporary guide lines show active snaps in the editor overlay. Inspector fields are unaffected, and each drag remains one Undo Step.

Named profiles live in `~/.config/camerino/profiles/<name>.toml` (created with `0600` permissions). Each profile holds its canvas, Studio Mode, profile-level Sources, scenes with their Source Placements, audio channels and filters, transitions, and output settings. A Source is defined once per profile and can be placed in several scenes; each placement keeps its own position, size, crop, opacity, visibility, lock, bounds, scaling filter, fill, stroke, corner radius and layer order (at most one placement per Source and scene), while the Source's content, type settings and runtime are shared. Legacy profiles that stored full sources inline in scenes are migrated automatically on load and saved in the new shape on the next edit. Profiles are saved automatically whenever the GUI edits them.

A Camera Source stores `node_id`, `node_name`, optional `format = { width, height, fps }` and optional `controls` (a map of modified V4L2 control names to raw device values). Missing `format` means Auto, matching the current Canvas-aware PipeWire negotiation; missing controls keep the device defaults. Changing the camera selected by a Source clears its format and controls. Camera Settings in the Inspector shows the device's live capabilities, applies changes without restarting capture and reapplies saved overrides when the Source starts; if two Sources use the same camera, the last applied settings win and the Inspector warns about it.

Each Source Placement also accepts optional Bounds keys: `bounds_mode` (`auto`, `stretch`, `fit`, `cover`, `fill_width`, `fill_height` or `max_only`), `bounds_align_x` (`left`, `center` or `right`), `bounds_align_y` (`top`, `center` or `bottom`), `bounds_w`, `bounds_h` and `crop_to_bounds`. Missing keys default to `auto`, center alignment and cropping disabled, so existing profiles load unchanged.

Each Source Placement also accepts an optional `scale_filter` (`nearest`, `area`, `bilinear` or `bicubic`, default `bilinear`) that controls how the Source is sampled when the placement scales it into the Scene, including with Bounds and Crop; the Source Placement Inspector exposes it as **Scaling filter** (disabled for Solid Color). It is independent of the Output `scale_filter`: the Canvas→Output scaling filter still applies when converting to each Output's resolution. `area` averages up to 3×3 samples in downscale and behaves as `bilinear` in upscale; `bicubic` uses a 4×4 Catmull-Rom kernel; multi-sample filters clamp samples to the cropped rectangle so cropped-out content never bleeds in.

Each Source Placement also accepts optional Fill and Stroke keys: `fill_enabled` (default `false`), `fill_color` (default `#000000`), `stroke_enabled` (default `false`), `stroke_color` (default `#000000`), `stroke_width` (default `4.0`, in canvas pixels) and `stroke_align` (`inside`, `center` or `outside`, default `inside`). Colors accept `#RRGGBB` or `#RRGGBBAA`. Fill is painted behind the Source content and Stroke over it, both within the Placement Frame (the Bounds box when Bounds is active, otherwise the direct position and size), multiplied by the Placement's Opacity and hidden with it; they also render when a visible Source has no texture yet, and Lock, hit-testing and snapping ignore them. Disabling Fill or Stroke keeps its stored values. Missing keys load disabled, so existing profiles are unchanged.

Each Source Placement also accepts an optional `corner_radius` (default `0`, in canvas pixels) that rounds the corners of the Source content, Fill and Stroke. The radius applies to the rectangle each layer paints (the content's visible rectangle and the Placement Frame), is clamped to half the shorter side of that rectangle so oversized values become a pill, and is rendered with antialiased circular arcs; Stroke Inside/Center/Outside follows the rounded contour and the inner corner becomes square once its radius is exhausted. `0` disables rounding, so existing profiles are unchanged. Corner Radius affects rendering only: Lock, hit-testing, the selection overlay and snapping stay rectangular.

Stream Keys are not part of the profile files: they are stored in the desktop keyring (`org.freedesktop.secrets`, default collection), one item per profile keyed by the profile name.

- Preferences treats the Stream Key as write-only: it shows whether one is stored, a blank field keeps the current key, typing a new value replaces it, and **Remove key** deletes it; all changes commit on **Apply**.
- Legacy profiles with a plaintext `stream.key` are migrated into the keyring and rewritten without it on load. If the keyring is unavailable or locked, the profile file is left untouched, an error is shown, migration is retried on the next load, and starting a Stream for that profile is refused until migration succeeds.
- Duplicating a profile copies the key into an independent entry; renaming moves the entry and deleting the profile removes it. Copying a profile TOML to another name outside the app does not carry the key.
- If the keyring is locked or unavailable, Camerino still starts and only operations that need the key fail with a clear error; there is no unlock prompt and no plaintext fallback.
- The key is redacted from logs and never appears in a child process's arguments or environment: Camerino opens the RTMP(S) connection itself, encodes Stream and Recording audio and video in-process and sends RTMP/FLV or fragmented MP4 directly; Media/Stinger decoding is the only runtime path that spawns `ffmpeg`, and it only handles local files without network URLs or keys. `stream.url` must use `rtmp://` or `rtmps://`; the key is appended as the stream name. RTMPS validates the server certificate and hostname against the system trust store.

- The first run creates the `default` profile with an empty `Scene 1`.
- Switching profiles is refused while a recording or stream is active (CLI and GUI both report an error).
- Create, duplicate, rename and delete profiles in **Preferences**; list and switch them from the CLI.
- A profile's recording settings default to fragmented MP4 (`h264_nvenc`, CQ 20, canvas resolution and FPS via 0×0/0, files in `~/Videos/camerino/camerino-YYYY-MM-DD_HH-MM-SS.mp4`); streaming defaults to H.264 NVENC, canvas resolution and FPS (0×0/0, follows the canvas), CBR 6000 kbps, keyframe 2 s, AAC 160 kbps.
- Both `[recording]` and `[stream]` accept optional encoder keys: `preset`, `tune`, `encoder_profile`, `b_frames`, `multipass`, `lookahead`, `aq`, `x264_threads`, `color_space`, `color_range` and `scale_filter`. **Preferences** shows them in a collapsed **Encoder options** expander under Recording and Streaming with values adapted to the selected codec: NVENC presets `p1`–`p7`, `libx264` presets `ultrafast`–`placebo`, `tune` values per codec, `encoder_profile` (`Auto`/`baseline`/`main`/`high` for H.264 and `Auto`/`main` for HEVC), `b_frames` 0–4 on H.264 NVENC, 0 on HEVC NVENC (this GPU does not support HEVC B-frames) or 0–16 on x264, `multipass` (`disabled`/`qres`/`fullres`, NVENC only), `lookahead` frames (`-1` = auto on x264, 0–32 on NVENC; 0 disables), `aq` (`off`/`spatial`/`temporal`/`spatial_temporal` on NVENC, or `off`/`fast`/`auto_variance`/`dark_bias` on x264), `x264_threads` (`libx264` only, **Threads (0 = auto)**: 0 or absent uses `max(1, logical CPUs / 2)`, explicit values are 1–64 and reserve the remaining CPU for the UI/render loop), `color_space` (`bt709` default or `bt601`), `color_range` (`limited` default or `full`) and `scale_filter` (`nearest`/`area`/`bilinear`/`bicubic` default). Output frames are scaled and converted on the GPU to NV12 (NVENC) or I420 (`libx264`) at the Output resolution and passed to the video encoder already in YUV; the in-process NVENC/x264 encoders write the color space and range into the bitstream VUI for both Stream and Recording; `scale_filter` applies only when the Output resolution differs from the Canvas, `area` averages 4, 6 or 9 weighted samples per pixel in downscale (and behaves as `bilinear` in upscale), and `bicubic` uses a 4×4 Catmull-Rom kernel. Changing the codec resets incompatible encoder options to that codec's defaults; color and scaling options are not codec-specific. When keys are missing, codec-aware defaults preserve the previous encoder behavior (`p4` on NVENC; `medium` on x264 Recording, `veryfast` + `zerolatency` on x264 Streaming; NVENC `tune` `hq`; 3 B-frames on H.264/x264 and 0 on HEVC; `lookahead` 0 on NVENC and auto on x264; x264 AQ `fast` and NVENC AQ `off`; `multipass` `disabled`; `encoder_profile` Auto; `x264_threads` auto), while color and scaling default to `bt709`, `limited` and `bicubic` (previously Output video was untagged BT.601 limited-range). Out-of-range or unknown values fail profile loading with an error; options valid for another codec are ignored for the selected codec. Changing these settings while an output is active takes effect the next time it starts.
- `recording.use_stream_encoder` (Preferences: **Use stream encoder while streaming**) defaults to `true`. When a Recording starts while a Stream is active, it reuses the Stream's encoded video instead of encoding twice and follows the Stream's codec, resolution, FPS, bitrate, keyframe interval, color space, color range, scaling filter, preset, tune, encoder profile, B-frames, multipass, look-ahead and adaptive quantization; Recording audio is still encoded separately with its own bitrate and separate tracks, in-process with `libfdk-aac`, the shared video encoder runs in-process through NVENC/x264 FFI, and the Recording sink writes fragmented MP4 directly without a per-Recording `ffmpeg` process. If the Stream stops, the Recording continues with the inherited video settings, and a later Stream reattaches without re-encoding. A Recording already running when a Stream starts keeps its own encoder. While sharing the stream encoder, pausing finalizes the current file and sends `RecordingSaved`; resuming opens a new file at the next keyframe and reports its path, and the elapsed timer restarts for the new file. A Recording write or in-process AAC/video encoding failure closes the current segment, stops the Recording and reports an error. Disable the setting to give Recording its own encoder settings even while streaming: an Own Recording runs its own in-process NVENC/x264 encoder with CQ/CRF quality control, `libfdk-aac` audio (mixed track plus optional titled separate tracks) and the fragmented MP4 muxer, honoring the recording codec, resolution, FPS, `cq`, encoder options, color metadata, 2 s GOP, audio bitrate and separate tracks; without a Stream it uses the same in-process path. Pausing an Own Recording stops feeding frames and discards audio blocks while paused, then resumes in the same file without a timeline gap; encoder initialization failures are returned synchronously and runtime encoder/muxer errors stop the Recording with a `Recording failed` error event.
- `stream.adaptive_bitrate` (Preferences: **Adaptive bitrate**) defaults to `true`, including existing profiles that omit the key. When upload congests, the Stream lowers its video bitrate along a ladder derived from `stream.bitrate_kbps` (100 %, 70 %, 50 %, 35 %, 25 %, 15 %, 10 % and 5 %, rounded to 100 kbps, minimum 300 kbps, duplicates removed; for example 6000 → 4200 → 3000 → 2100 → 1500 → 900 → 600 → 300) and recovers one step after 30 s of stable connection. Video codec, resolution, FPS, keyframe interval and audio bitrate stay fixed, and a new Stream starts at the configured ceiling. It lowers immediately when the sink queue drops chunks or the sink fails/stalls, after 2 s of sustained sink pressure (queue occupancy ≥ 50 % or a blocked video write ≥ 500 ms), and one step for the next reconnect attempt on entering reconnection and after each failed attempt, down to the floor. Congestion is only evaluated once the sink has written its first video keyframe to the RTMP session, so connection setup time and startup backlog do not trigger downshifts or restart the encoder at stream start. Each adjustment restarts the encoder and reconnects the sink at the next keyframe, logging `camerino: adaptive bitrate: <old> -> <new> kbps (<reason>)` to stderr. While a Recording reuses the Stream encoder, adjustments are suspended by default; enable `recording.split_on_stream_bitrate_change` (Preferences: **Split recording when stream bitrate adapts**) to instead finalize the current file (`RecordingSaved`) and open a new one at the next keyframe with the new bitrate and a restarted elapsed timer on every adjustment. Disable `stream.adaptive_bitrate` to keep the configured bitrate fixed.
- A Stream that loses its server connection (the RTMP connection closes or is rejected, the video encoder ends, or the sink stops consuming video for 10 s, or the configured keyframe interval plus 5 s when longer) stays active and reconnects automatically with exponential backoff (1, 2, 4, 8, 16 and then 30 s, reset on recovery) until stopped. `stream stop` cancels pending retries immediately. With adaptive bitrate disabled or suspended for a shared Recording, the shared Stream encoder keeps running during the outage so a Recording using Stream Encoder Reuse continues without interruption; otherwise reconnect attempts use lower bitrate rungs and the encoder restarts at the new bitrate. The Stream reattaches at the next keyframe. While reconnecting, the GUI status bar shows `Reconnecting`, the tray tooltip shows `Reconnecting`, and desktop notifications report the disconnection and recovery. Starting a Stream fails only for configuration or launch errors; any sink exit after launch enters reconnection.
- Audio channels can be system audio (a PipeWire sink monitor), microphones, Media source audio, or the shared Browser audio channel. Filters (`Noise Gate`, `Noise Suppression` via RNNoise, `Compressor`) can be reordered per channel.

## CLI

```text
camerino                                      Open or show the window (starts the GUI if needed)
camerino record [start|stop|toggle|pause|resume]
camerino stream [start|stop|toggle]
camerino scene <name|next|prev> [--cut]
camerino profile list|switch <name>
camerino status [--json]
camerino quit                                 Stops outputs gracefully and exits
camerino --help
```

- Commands that need the engine (`record`, `stream`, `scene`) automatically start a background headless instance if none is running. `status` and `quit` report when nothing is running without starting it.
- The GUI and CLI share one process over `$XDG_RUNTIME_DIR/camerino.sock`.
- `quit` and `on_window_close = "quit"` stop active outputs cleanly before exiting (recording files are finalized).
- Starting a Stream (`stream start`, or `stream toggle` while idle) asks for confirmation in the Camerino window when `confirm_stream_start = true`; stopping one (`stream stop`, or `stream toggle` while streaming, including while reconnecting) asks for confirmation when `confirm_stream_stop = true`. In both cases the window is presented if the instance is hidden or headless, and the CLI waits for the answer. Confirming prints `Stream started` or `Stream stopped`; cancelling (Cancel, Esc, or closing/hiding the window) prints `Stream start cancelled` or `Stream stop cancelled` and exits with status 1 (for a cancelled stop, the Stream keeps running). While any start or stop confirmation is open, another start, stop or `toggle` request fails immediately with `A streaming confirmation is already open`.
- `camerino scene <name|next|prev>` switches Scenes using the selected Transition both in Studio Mode and outside it; `--cut` forces an immediate Cut. `next`/`prev` are relative to the active Preview/Program Scene, or to the destination Scene while a Transition is in flight. The command responds immediately after starting the Transition. Requesting a new Scene mid-transition finishes the current Transition at its destination and starts a new one from there; requesting the in-flight destination again without `--cut` does nothing, while `--cut` to it completes the cut immediately.
- `camerino status --json` includes `stream_state` (`idle`, `live` or `reconnecting`) and `stream_bitrate_kbps` (the current adaptive video bitrate, `0` while idle); while a Stream reconnects, `streaming` stays `true` and `stream_elapsed_ms` keeps counting.
- Starting a Recording while a Stream is active prints `Recording started (using stream encoder): <path>` when Stream Encoder Reuse applies. Resuming a paused shared Recording prints `Recording resumed: <path>` for the new segment file and notifies `Recording saved` when pausing finalized the previous file.

### niri keybind examples

Camerino never edits your niri configuration. Add binds you like, for example:

```kdl
binds {
    Mod+Shift+R { spawn-sh "camerino record toggle"; }
    Mod+Shift+P { spawn-sh "camerino record pause"; }
    Mod+Shift+S { spawn-sh "camerino stream toggle"; }
    Mod+Shift+N { spawn-sh "camerino scene next"; }
    Mod+Shift+C { spawn-sh "camerino scene next --cut"; }
}
```

## GUI

- Header: Record/Stop, Pause/Resume, Stream/Stop, Undo/Redo, Studio Mode toggle, Canvas preview toggle (eye icon; same setting as Preferences), Preferences and Quit. The Studio Mode toggle is disabled while any Transition is in flight and keeps its on/off state until the Transition finishes or is cancelled.
- Status bar (bottom): independent flat widgets with symbolic icons, no backgrounds or borders, and fixed reserved widths/positions so value changes and activation/deactivation do not shift neighboring indicators. On the left, `Not streaming` (gray `network-idle-symbolic`) is shown only while idle; Recording (`media-record-symbolic` red, or `media-playback-pause-symbolic` while paused) and Streaming (`network-transmit-receive-symbolic` purple, or `network-offline-symbolic` amber while reconnecting) are separate widgets that appear side by side when both Outputs are active, each with its own elapsed timer and the total Stream bitrate (video + audio) in its widget. Idle and Recording share a fixed-width primary slot so Streaming stays fixed when either changes. On the right, separate fixed-width widgets with neutral icons show measured FPS of frames rendered for active Outputs versus configured Canvas FPS (`FPS 59.9/60.0`, or `FPS —/60.0` while idle), NVIDIA GPU utilization scoped to Camerino plus its `ffmpeg` and Browser (WPE WebKit) child processes, summed from NVML per-process SM utilization (`GPU 3%`, other GPU processes excluded; hidden without reserving a gap when no NVIDIA GPU/NVENC or per-process query is available), the CPU of those same processes as a percentage of the whole machine (`CPU 3.4%`) and their summed PSS memory (`RAM 70 MB`). Metrics refresh at 1 Hz and are sampled only while the window is visible.
- Left: scenes list and the current scene's source placements (topmost layer first) with add, duplicate, rename and remove scene buttons, plus add/remove and layer up/down buttons for Source Placements. **Add scene** opens a text dialog defaulting to the next free `Scene N`; **Duplicate scene** opens a text dialog prefilled with the next free `<name> N` starting at 2 (`<name> 2`, `<name> 3`, …), inserts the copy immediately after the original and copies its Source Placements while sharing the same Sources; **Rename scene** opens a text dialog prefilled with the current name. Scene names are trimmed and must be non-empty (New Scene keeps its default when left empty) and must not match another scene; validation errors stay in the dialog and Cancel makes no change. The add-source menu offers source types plus **Existing sources** to place a profile Source in the current scene; placements in more than one scene show **Used in N scenes**. Each Source Placement row has lock and eye buttons at the end: the eye toggles the placement's visibility with its own Undo Step (hidden rows have dimmed text), and the lock toggles its canvas lock with its own Undo Step. Clicking either button does not change the selected row.
- Center: in Studio Mode, **Preview** (editable) and **Program** (live output) panes; without Studio Mode a single canvas. Both panes render at the resolution set by the global `[preview]` maximum box (default 480×300), or show a **Preview disabled** placeholder with an **Enable preview** button when the Canvas preview is turned off. Sources can be selected, dragged and resized on the Preview canvas, with snapping to the Canvas and other visible placements (toggleable in **Preferences → Snapping**, inverted by holding `Ctrl`) and temporary alignment guides; when Bounds is active, dragging moves the Bounds box and the corner handle resizes its width and height. Hidden and locked placements are skipped by canvas hit-testing (clicks pass through to visible unlocked placements underneath), and a locked placement can still be selected and edited from the Sources list and Inspector (its overlay shows a selection outline without a resize handle). Crop/opacity/geometry/bounds/fill/stroke/corners are in the inspector.
- Sources: Monitor, Window, Camera, Image, Text, Solid Color, Media (video + audio; play/pause, restart, seamless loop; video decodes with CUDA/NVDEC on the NVIDIA GPU, scaled to at most the Canvas size with a software fallback) and Browser (URL, page size, custom CSS/JS, transparent background, mute, reload). Editing a shared Source's name or type settings applies live to every scene where it appears (including Program); transform, crop, opacity, visibility, lock, bounds, scaling filter, fill, stroke and corner radius belong to the placement in the edited scene. Removing a placement leaves the Source available in its other scenes; removing its last placement deletes the Source and its Media audio channel.
- Transitions: Cut, Fade, Slide (left/right/up/down), Random (no immediate repeat) and Stinger (video with or without alpha, transition point in ms, optional audio). The Transition selector, duration and **Stinger…** controls are always visible; **Cut** and **Transition** action buttons appear only in Studio Mode, where they move Preview to Program. Outside Studio Mode, clicking another Scene in the Scenes list applies the selected Transition live to the single Canvas and any active Recording/Stream instead of cutting; selecting `Cut` as the Transition still cuts instantly, clicking the active Scene does nothing, and requesting the in-flight destination again does nothing. If another Scene is requested mid-transition, the current Transition finishes at its destination and a new Transition starts from there toward the requested Scene. During any Transition the single Canvas shows the composited Transition without its selection overlay and ignores click/drag/resize gestures, while the Scenes list, Sources list, Inspector and Transition controls stay enabled and target the destination Scene; Transition setting changes affect only the next Transition. A failed Stinger shows a toast and leaves the current Scene unchanged. `camerino scene … [--cut]` follows the same rules from the CLI, and active Outputs include the Transition regardless of the `[preview]` setting.
- Inspector: source name, visibility, lock, opacity, transform, Bounds, crop, Scaling filter, Fill, Stroke, Corners, type-specific settings, portal picker for Monitor/Window, camera selector with summary and **Camera Settings…** dialog (format, image, exposure, white balance, focus/zoom sliders with numeric fields in device units, reset to defaults), media controls and browser Apply/Reload.
- Fill and Stroke: each has an **Enabled** switch and hex **Color** entry (`#RRGGBB` or `#RRGGBBAA`); Stroke adds **Width** in canvas pixels (0.1–500, one decimal) and **Alignment** (Inside, Center or Outside). Controls for a disabled effect are insensitive while retaining their values, and changes apply live with Undo/autosave. Fill draws behind the Source content and Stroke over it on the Placement Frame; both hide with the Placement, are multiplied by its Opacity, render even when the Source has no texture, and do not affect Lock, hit-testing or snapping. Stroke Outside and Center may extend past the Canvas and are clipped at the output edge.
- Corners: **Radius** in canvas pixels (0–1000, one decimal) rounds the corners of the Source content, Fill and Stroke; `0` disables rounding and the value is clamped to half the shorter side of each painted rectangle. Changes apply live with Undo/autosave; Lock, hit-testing, the selection overlay and snapping remain rectangular.
- Bounds: **Auto** uses the direct transform size and ignores Bounds. **Stretch** fills the box ignoring aspect ratio; **Fit** fits inside preserving aspect ratio; **Cover** fills the box preserving aspect ratio and overflows unless **Crop to bounds** is enabled; **Fill Width** and **Fill Height** match one box axis preserving aspect ratio and align the other; **Maximum size only** behaves like Fit but never scales above the source's native 1:1 size. Alignment (3×3, default center) places the scaled content inside the box. Manual crop is applied before Bounds, the intrinsic size follows live source resolution changes, and Solid Color uses its Auto size as the reference aspect ratio. Choosing a bounds mode seeds the box from the current transform size; returning to Auto bakes the visible result (including effective clipping) into X/Y/Width/Height and manual crop. While Bounds is active, Transform Width/Height are read-only and show the rendered size, and Crop to bounds is available only for Cover, Fill Width and Fill Height.
- Mixer: per-channel VU, volume, Mute, Mon (monitor), Filters, and remove; master VU/volume/mute. `Add Channel` lists system audio monitors, microphones and Browser audio.
- Undo/Redo: header buttons (disabled when the corresponding stack is empty, with tooltips naming the step) and `Ctrl+Z` (Undo), `Ctrl+Shift+Z` / `Ctrl+Y` (Redo) in the main window. They cover edits to the active profile's Scenes, Source Placements, Sources (including shared Source properties and Bounds), Audio Channels, filters, mixer volume/mute/monitoring and Transitions/Stinger. Navigation and Take/Cut, Outputs and Media transport, portal Monitor/Window selection, Profile management and Stream Keys, Preferences and the Studio Mode toggle are not Undo Steps. History is linear, in memory, per active Profile, holds up to 100 steps, and is discarded on Profile switch or restart. A new edit after undo discards redo; excluded actions do not. Continuous gestures — dragging a placement on the canvas, dragging a slider, holding a spin button or typing in a field — coalesce into one step (typing closes on focus loss, Scene/Source change or a ~600 ms pause), and composite actions (adding a Media source, removing the last placement of a Source, removing, duplicating or renaming a Scene) are one step. Undo/Redo apply live and autosave, even while recording or streaming, and preserve Canvas, Recording, Stream, Studio Mode settings and portal restore tokens. In Studio Mode Undo/Redo moves only Preview to the affected Scene and selects the affected Source; outside Studio Mode the visible Scene is never changed and an off-scene change shows a toast naming the Scene. In the main window `Ctrl+Z`/`Ctrl+Shift+Z`/`Ctrl+Y` always act on the Profile history, even while a text field is focused (undoing the field's edit burst and rebuilding the inspector instead of using the text widget's native undo); modal dialogs are unaffected.

### Tray icon

- With `tray.always = true` (the default, including for existing configs that omit the key), a StatusNotifierItem tray icon stays registered for the whole lifetime of the process: while the window is visible, while a GUI instance is hidden in the background, and in headless instances.
- With `tray.always = false`, a hidden GUI with `on_window_close = "background"` registers the tray icon only while its window is hidden, and a headless instance registers it only when `tray.headless = true`.
- Menu: **Open**, **Start/Stop Recording**, **Start/Stop Streaming**, **Quit**. Left click opens the window; when the window is already visible it presents and focuses it instead of hiding it. The icon and tooltip reflect idle, recording, streaming or both. **Start Streaming** and **Stop Streaming** follow the same confirmation rules as the header button, showing the window with the dialog when the instance is hidden or headless. `on_window_close = "quit"` still exits the application and removes the tray icon.
- If no StatusNotifierWatcher is available the icon is skipped silently.

### Browser audio note

WPE WebKit 2.54 does not expose a per-view PCM callback. Page audio from all Browser sources is routed to a dedicated PipeWire sink (`camerino_browser`) and captured as one shared **Browser** audio channel in the mixer; each Browser source still has its own **Mute audio** setting. On page load Camerino performs a synthetic click and injects a small helper script so autoplay/WebAudio can start without manual interaction. Page mouse/keyboard interaction is not part of v1.

## Troubleshooting

- **Monitor/Window selection** opens the desktop portal picker; the selection is persisted with a restore token. If a stored token is rejected it is cleared and an error notification is shown; pick the source again.
- **Stream key / keyring errors**: if starting a Stream or saving the Stream Key reports a locked or unavailable desktop keyring, unlock your login keyring (or make sure a Secret Service provider such as `gnome-keyring` is running on the session bus) and try again. Camerino never prompts to unlock it and never falls back to storing the key in plaintext.
- **Browser source rendering on NVIDIA**: if WebKit's Skia compositor misbehaves, try `WEBKIT_SKIA_ENABLE_CPU_RENDERING=1` or `WEBKIT_USE_SKIA_FOR_COMPOSITION=0`.
- **Transparent WebM in Browser sources**: GStreamer's VA-API VP9 alpha decoder (`vavp9alphadecodebin`) produces corrupt frames on this machine, so Camerino lowers its rank through `GST_PLUGIN_FEATURE_RANK`; WebKit falls back to the software VP9 alpha decoder (`vp9alphadecodebin`) while any existing `GST_PLUGIN_FEATURE_RANK` entries are preserved.
- **Renderer / memory**: Camerino selects `GSK_RENDERER=gl` by default so GTK presents the engine's preview textures zero-copy through DMA-BUF and `GtkGraphicsOffload`; if offload cannot attach (for example on an unsupported surface), GTK falls back to GSK rendering automatically. Export `GSK_RENDERER=cairo` to use the lower-memory software renderer, in which case the preview falls back to CPU readback.
- **Debug helpers**: `CAMERINO_DEBUG=1` (verbose diagnostics), `CAMERINO_RENDER_NODE=/dev/dri/renderD128` (pick another EGL render node), `CAMERINO_CONFIG_DIR=/path` (isolated config directory for testing).
- Headless process logs: `~/.local/state/camerino/camerino.log`.

## Architecture summary

- `src/main.rs`, `src/app.rs`, `src/ipc.rs`: lifecycle, single instance socket, CLI, tray actions, output orchestration.
- `src/config.rs`: global config and named profiles.
- `src/history.rs`: per-Profile Undo/Redo history of the undoable Profile slice and change-focus diffing.
- `src/bounds.rs`: Bounds geometry (scaling modes, alignment, Crop to Bounds and Auto transitions).
- `src/engine/`: compositor (`gl.rs` + `gl_compositor.c` with OpenGL/EGL on the NVIDIA render node), scenes/transitions/stinger, media and PipeWire capture (`pw_capture.c`), GPU output scaling and YUV conversion (NV12 for NVENC, I420 for `libx264`) with asynchronous PBO readback and a pooled frame buffer, `aac.rs` (in-process AAC-LC encoder through `libfdk-aac`), `video_encoder.rs` + `video_encoder_shim.c` (in-process NVENC through `libnvidia-encode`/CUDA and x264 through `libx264`, producing FLV video tags), `mp4.rs` (in-process fragmented MP4 muxer with incremental `moof`/`mdat` fragments), `rtmp.rs` (in-process RTMP/RTMPS publish session with direct audio, video and script sends), the shared in-process video encoder fanning FLV tags out to the in-process Stream and Recording sinks when Stream Encoder Reuse applies, a dedicated in-process encoder for Own Recordings, the reusable in-process recording sink (`AacEncoder` + `FragmentedMp4Writer`), `ffmpeg` only for media/stinger decoding and probes, text/image helpers.
- `src/audio/`: PipeWire/Pulse capture and monitoring (`pulse.c`), mixer thread, gate/compressor/RNNoise filters, device discovery through `pactl`.
- `src/web/`: WPE WebKit 2.54 custom WPE Platform shim (`wpe_platform.c`).
- `src/capture/portal.rs`: ScreenCast portal session via `ashpd`.
- `src/gui.rs`: GTK4/libadwaita interface, editor, inspector, mixer, dialogs.
- `src/preview_snap.rs`: device-pixel-aligned container for `GtkGraphicsOffload` preview presentation and its shared overlay coordinate transform.
- `src/metrics.rs`: status-bar Output state labels, measured Output FPS, process/CPU/RAM sampling and GPU monitoring.
- `src/tray.rs`: StatusNotifierItem + DBusMenu via `ksni`.

## License

MIT — see [LICENSE](LICENSE).
