# AGENTS.md

Camerino is a lightweight, OBS-like capture, composition, recording and streaming application built only for this machine (CachyOS, niri/Wayland, PipeWire, Intel UHD + NVIDIA GTX 1650). Repository language is English: code, UI, comments, docs and commit messages.

## Context pointers

Read only what the task needs:

- `GLOSSARY.md` — before naming or modelling domain concepts.
- `docs/ARCHITECTURE.md` — before moving code between crates or adding dependencies; run `python3 scripts/check-boundaries.py` afterwards.
- `docs/adr/` — the matching ADR before changing capture, rendering, encoding, browser source, process model or platform assumptions.
- `docs/CLI.md` — CLI commands, exit codes and keybinds.
- `docs/CONFIGURATION.md` — config/profile keys, defaults and validation.
- `docs/GUI.md` — GUI behavior, tray and browser audio.
- `docs/WIREFRAME.md` — ASCII wireframes of the main window (base and Studio Mode layouts).
- `docs/TROUBLESHOOTING.md` — portal, keyring, NVIDIA, renderer and log diagnostics.

| Task | Start here |
|---|---|
| Profile/config schema, validation, bounds, snapping, undo | `crates/camerino-model/src/` |
| Backend traits, frames, clock | `crates/camerino-contracts/src/` |
| Local logging install, rotation, filters, redaction | `crates/camerino-log/src/` |
| Test doubles for engine/host tests | `crates/camerino-testkit/src/` |
| GL/EGL composition and frame conversion | `crates/camerino-render/src/gl.rs`, `render_util.rs` |
| ScreenCast/PipeWire/V4L2 capture | `crates/camerino-capture/src/` |
| Audio devices, mixer, filters | `crates/camerino-audio/src/` |
| Encoders, MP4, RTMP, output sessions | `crates/camerino-output/src/` |
| Browser source shim | `crates/camerino-web/src/` |
| Person segmentation / Background Removal inference | `crates/camerino-vision/src/` |
| Scene graph, transitions, media/stinger, streaming | `crates/camerino-engine/src/` |
| App state, profiles, IPC, tray, secrets, metrics, web control server/API | `crates/camerino-host/src/` |
| Web SPA source (built `web/dist` embedded; run `pnpm build`/`pnpm check`) | `web/` |
| GTK editor, inspector, mixer, dialogs, preview | `crates/camerino-gui/src/` |
| CLI, single-instance dispatch, wiring | `crates/camerino-app/src/main.rs`, `wiring.rs` |

## Commands

- Build: `cargo build --release`
- Test: `cargo test`
- Format: `cargo fmt --check`
- Lint: `cargo clippy --all-targets -- -D warnings`
- Boundaries: `python3 scripts/check-boundaries.py`
- Third-party licenses: `python3 tools/gen_third_party_licenses.py` (regenerate `THIRD_PARTY_LICENSES.md` after changing dependencies, embedded assets, or system dependencies; canonical texts live in `tools/licenses/`)

System dependencies: Rust/Cargo, GTK4 + libadwaita, PipeWire, EGL/OpenGL ES, WPE WebKit 2.54 (`wpe-webkit-2.0` pkg-config), librnnoise, xkbcommon, `libfdk-aac` (`fdk-aac` pkg-config), `ffnvcodec` headers with `libnvidia-encode`/`libcuda`, `x264` headers/library (`pkg-config x264`), ONNX Runtime (`libonnxruntime` pkg-config/headers and `libonnxruntime.so`, loaded with `dlopen` at runtime for Background Removal), `curl` (downloads the optional external MODNet model for Background Removal), the system `ffmpeg` binary (media/stinger decoding, probes and test validation; no output path spawns it) and GIO TLS for RTMPS. Spawn `ffmpeg` at runtime only for those non-output paths and `curl` only for the MODNet model download; never link libav or depend on OBS code.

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
- Main window layout or region changes: update `docs/WIREFRAME.md`.
- New or renamed crate or entry module: update the navigation map in `AGENTS.md`.
