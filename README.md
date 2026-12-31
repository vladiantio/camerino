# Camerino

Camerino is a lightweight, OBS-like screen capture, scene composition, recording and streaming application built for this machine (CachyOS, niri/Wayland, PipeWire, Intel UHD + NVIDIA GTX 1650 Mobile). It is an independent project: it shares no code with OBS Studio.

- Native Rust + GTK4/libadwaita UI.
- Own OpenGL/EGL compositor on the NVIDIA render node.
- Monitor/window capture through `xdg-desktop-portal` ScreenCast + PipeWire; cameras and audio directly through PipeWire, with camera formats and controls queried and applied through V4L2 ioctls.
- Browser sources through WPE WebKit with an application-owned WPE Platform implementation.
- Stream and Recording video encoding runs in-process through NVENC (`libnvidia-encode` + CUDA) or x264 (`libx264`) behind C shims; Stream and Recording audio encoding, the fragmented MP4 muxer, the RTMP(S) connection and FLV tags also run in-process (`libfdk-aac` and Camerino's own muxer). No output path spawns `ffmpeg`; the system `ffmpeg` process remains only for Media/Stinger decoding and probes (and tests). Stream keys never enter child process arguments or environment.
- Camera background removal without a green screen (MediaPipe Selfie Segmentation embedded, or optional MODNet, through ONNX Runtime CPU inference with SHA-256-verified on-demand download) as a Camera Source setting.
- Single instance with a local CLI control socket, named profiles, Studio Mode, transitions (cut, fade, slide, random, stinger), audio mixer with reorderable filters, a StatusNotifierItem tray icon, and an optional embedded web control panel with live Program MJPEG preview (loopback by default, token-protected beyond localhost).

Design vocabulary and decisions live in [GLOSSARY.md](GLOSSARY.md) and [docs/adr/](docs/adr/).

## Footprint

Measured on the target machine with the release build:

- Binary: ~9.2 MiB / 9.61 MB (`target/release/camerino`, within the 10 MB budget; includes the embedded ~450 KB MediaPipe Selfie Segmentation model and the embedded web SPA; the optional ~25.9 MB MODNet model is kept outside the binary).
- Idle GUI (no Browser/Media sources): ~70 MB PSS (`/proc/<pid>/smaps_rollup`; RSS is ~165 MB because shared NVIDIA/GTK libraries are counted in full per process).
- 1080p60 NVENC recording with a static scene: ~7 % of total CPU on the 12-thread i5-11400H (Camerino, previously including its `ffmpeg` child). With a 1080p Camera source and Background Removal active, headless recording measured ~2.9 % total CPU (filter disabled: ~1.8 %) and ~323 MB PSS including recording/NVENC overhead (filter disabled: ~287 MB); an empty headless profile stays at ~62 MB PSS.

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
- ONNX Runtime (`pkg-config libonnxruntime` headers and `libonnxruntime.so`, for example the `onnxruntime-cpu` or `onnxruntime-opt-cuda` package), loaded dynamically for Background Removal; the MediaPipe Selfie Segmentation model is embedded in the binary (`crates/camerino-vision/assets/`, Apache-2.0), while the optional MODNet model (~25.9 MB, Apache-2.0) is downloaded on demand to `~/.local/share/camerino/models/modnet.onnx` (`XDG_DATA_HOME` or `CAMERINO_MODELS_DIR`)
- `curl` (downloads the optional MODNet model)
- `ffmpeg`/`ffprobe` (Media/Stinger decoding, probes and test validation)
- `xdg-desktop-portal-gnome` (ScreenCast picker), `notify-send` (libnotify)

## Build and install

```sh
cargo build --release
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

Install for the current user (or run `cargo install --path crates/camerino-app`):

```sh
install -Dm755 target/release/camerino ~/.local/bin/camerino
install -Dm644 assets/camerino.desktop ~/.local/share/applications/io.github.camerino.Camerino.desktop
install -Dm644 assets/icons/hicolor/scalable/apps/camerino.svg \
  ~/.local/share/icons/hicolor/scalable/apps/camerino.svg
```

Make sure `~/.local/bin` is in `PATH`. The desktop entry uses `Exec=camerino` and `Icon=camerino`.

## Configuration

Global settings live in `~/.config/camerino/config.toml`; a minimal example:

```toml
active_profile = "default"
on_window_close = "background" # "background" or "quit"

[preview]
max_width = 480
max_height = 300
fps = 30

[web]
enabled = true
bind = "127.0.0.1" # set "0.0.0.0" for LAN access; token login is then required
port = 8765

[tray]
always = true
```

Named profiles live in `~/.config/camerino/profiles/<name>.toml` (created with `0600` permissions). Stream Keys are stored in the desktop keyring, not in profile files.

See [docs/CONFIGURATION.md](docs/CONFIGURATION.md) for every global and profile key, defaults and validation, Stream Key storage, and Records/Stream encoder, color and audio behavior.

## CLI

Control the running instance over `$XDG_RUNTIME_DIR/camerino.sock`:

- `camerino` — open or show the window.
- `camerino service start|stop|status|restart|run` — manage the background service.
- `camerino record [start|stop|toggle|pause|resume]`
- `camerino stream [start|stop|toggle]`
- `camerino scene <name|next|prev> [--cut]`
- `camerino profile list|switch <name>`
- `camerino models download modnet [--force]` — download and verify the optional MODNet model.
- `camerino status [--json]`
- `camerino quit [--force]`
- `camerino --help`

See [docs/CLI.md](docs/CLI.md) for confirmation rules, exit codes, JSON status fields and niri keybind examples.

## GUI

GTK4/libadwaita interface with Studio Mode Preview/Program panes, Inspector, Audio Mixer, Transitions and Undo/Redo, plus a StatusNotifierItem tray icon and shared Browser audio routing. See [docs/GUI.md](docs/GUI.md) and the [main window wireframe](docs/WIREFRAME.md).

## Web interface

Camerino can serve a browser control panel with Program preview at `http://127.0.0.1:8765/` (configurable under `[web]`, including `bind = "0.0.0.0"` for LAN access). It controls scenes, Studio Mode, Recording, Streaming, profiles and audio mute/volume, and previews the Program as MJPEG. Non-loopback binds require the token stored in `~/.config/camerino/web-token`; **Preferences → Web** shows the address and lets you copy or regenerate it. The SPA lives in `web/` (Svelte + Vite with pnpm); its built `dist/` is committed and embedded into the binary. See [docs/WEB.md](docs/WEB.md).

## Troubleshooting

Portal, keyring, NVIDIA renderer and transparent WebM issues, debug environment variables and log locations are covered in [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

## Architecture summary

Camerino is a Cargo workspace. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for crate boundaries and the crate layout; run `python3 scripts/check-boundaries.py` for the automated check. The `camerino` binary is produced by `camerino-app` in `crates/camerino-app`.

## Documentation

- [Configuration](docs/CONFIGURATION.md)
- [CLI](docs/CLI.md)
- [Web interface](docs/WEB.md)
- [GUI](docs/GUI.md)
- [Main window wireframe](docs/WIREFRAME.md)
- [Troubleshooting](docs/TROUBLESHOOTING.md)
- [Architecture](docs/ARCHITECTURE.md)
- [Glossary](GLOSSARY.md)
- [Architecture Decision Records](docs/adr/)
- [Research notes](docs/research/)

## License

MIT — see [LICENSE](LICENSE). Third-party components, models, packages, libraries, and tools are listed in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
