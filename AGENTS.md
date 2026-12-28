# AGENTS.md

Camerino is a lightweight, OBS-like capture, composition, recording and streaming application built only for this machine (CachyOS, niri/Wayland, PipeWire, Intel UHD + NVIDIA GTX 1650). Repository language is English: code, UI, comments, docs and commit messages.

## Context pointers

- `GLOSSARY.md` — canonical domain terms (Scene, Source, Canvas, Preview, Program, Audio Channel, Profile, Output, Fragmented MP4). Read it before naming or modelling domain concepts; use these terms in code, UI and docs.
- `docs/ARCHITECTURE.md` — crate boundaries, dependency rules and operation paths. Run `python3 scripts/check-boundaries.py` after moving code between crates or adding dependencies.
- `docs/adr/` — architectural decisions. Read the relevant ADR before changing capture, rendering, encoding, browser source, process model or platform assumptions; add or supersede an ADR when a hard-to-reverse decision changes.

## Commands

- Build: `cargo build --release`
- Test: `cargo test`
- Format: `cargo fmt --check`
- Lint: `cargo clippy --all-targets -- -D warnings`
- Boundaries: `python3 scripts/check-boundaries.py`

System dependencies: Rust/Cargo, GTK4 + libadwaita, PipeWire, EGL/OpenGL ES, WPE WebKit 2.54 (`wpe-webkit-2.0` pkg-config), librnnoise, xkbcommon, `libfdk-aac` (`fdk-aac` pkg-config), `ffnvcodec` headers with `libnvidia-encode`/`libcuda`, `x264` headers/library (`pkg-config x264`), the system `ffmpeg` binary (media/stinger decoding, probes and test validation; no output path spawns it) and GIO TLS for RTMPS. Spawn `ffmpeg` at runtime only for those non-output paths; never link libav or depend on OBS code.

## Invariants

- Target only this machine's stack; keep backends behind internal traits rather than compatibility layers.
- The engine owns an OpenGL/EGL context on the NVIDIA render node; GTK4 only presents the preview. Capture (portal ScreenCast for monitors and windows, PipeWire for cameras and audio), WPE browser frames and media frames enter as DMA-BUF/EGLImage with SHM fallback.
- Single instance: CLI commands talk over `$XDG_RUNTIME_DIR/camerino.sock`. Closing the window keeps the engine alive unless `on_window_close = "quit"`; a hidden GUI registers a StatusNotifierItem tray icon (with DBusMenu) that disappears when the window is shown, and headless instances register the same tray icon when `tray.headless = true` (default).
- Profiles are self-contained TOML files under `~/.config/camerino/profiles/<name>.toml`; active profile and UI preferences live in `~/.config/camerino/config.toml`. Refuse profile switches while any Output is active.
- Leave the user's niri configuration untouched; document example keybinds in `docs/CLI.md` instead.
- Footprint budgets: release binary ≤ 10 MB, idle GUI RAM ≤ 100 MB without Browser/Media sources, 1080p60 NVENC recording ≤ 15 % total CPU without Browser/Media sources.

## Docs to update with behavior changes

- New or changed domain term: update `GLOSSARY.md`.
- New architectural decision: add an ADR in `docs/adr/`.
- New CLI command or keybind: update `docs/CLI.md`. New config key: update `docs/CONFIGURATION.md`.
