# Architecture

Camerino is a single-process desktop application for capture, composition, recording and streaming on one machine (niri/Wayland, PipeWire, Intel UHD + NVIDIA). This document records the crate boundaries and the invariants enforced by `scripts/check-boundaries.py`. Domain terms live in [`GLOSSARY.md`](../GLOSSARY.md); hard-to-reverse decisions live in [`docs/adr/`](adr/).

## Workspace layout

The repository is a virtual Cargo workspace. Crates are extracted incrementally from the original single crate; the workspace always builds and passes its tests after each extraction step.

Current crates:

```text
Cargo.toml                     virtual workspace
crates/
  camerino-model/              pure domain: profile/config schema, normalization,
                               bounds, snapping, undo/redo history, SecretStore port,
                               shared color/YUV conversion spec
  camerino-contracts/          shared contracts: pooled VideoFrame/FramePool,
                               GlAccess handoff, Clock/SystemClock/ManualClock,
                               CaptureBackend and OutputBackend traits
  camerino-render/             OpenGL/EGL compositor (gl + gl_compositor.c),
                               image/text rendering helpers (render_util)
  camerino-capture/            portal ScreenCast, PipeWire and V4L2 camera (C shims)
  camerino-audio/              PipeWire/Pulse capture and monitoring, mixer,
                               filters (pulse.c, RNNoise)
  camerino-output/             encoders (NVENC/x264/AAC), MP4, RTMP, output sinks
                               (video_encoder_shim.c)
  camerino-web/                WPE WebKit platform shim (wpe_platform.c)
  camerino-vision/             person segmentation inference (ONNX Runtime C shim
                               loaded dynamically via dlopen, embedded MediaPipe
                               Selfie Segmentation model, external MODNet model
                               downloader with SHA-256 verification)
  camerino-engine/             scene graph runtime, transitions, media/stinger
                               playback, output sessions and tick scheduling;
                               lib.rs facade + lifecycle/sources/transitions/
                               outputs/streaming/preview/render modules
  camerino-testkit/            dev-only doubles: FakeCaptureBackend, in-memory
                               FakeOutputBackend; re-exports ManualClock
  camerino-host/               application core (no GTK): App state, profile/secret/
                               IPC, tray, metrics, notifications, GuiBridge trait,
                               embedded web control server/API with MJPEG preview
  camerino-log/                local logging implementation (log::Log sink, file
                               rotation, filters, redaction); installed only by
                               camerino-app
  camerino-gui/                GTK4/libadwaita window, editor, inspector, mixer,
                               dialogs, preview presentation (preview_snap), Browser
                               interaction windows and GTK Application/MainLoop/
                               confirmation dialogs; lib.rs facade + lists/editing/
                               inspector/camera/dialogs/preview/browser modules
  camerino-app/                binary crate `camerino`: main.rs CLI parsing and
                               composition root wiring.rs (GTK runtime, GuiBridge
                               install and main-loop driving)
web/                           Svelte 5 + TypeScript + Vite SPA source (pnpm);
                               built dist/ is committed and embedded by camerino-host
scripts/
  check-boundaries.py          verifies the crate dependency rules below
```

The binary name stays `camerino`; only the package location changes (`cargo install --path crates/camerino-app`).

## Boundaries

| Crate | Responsibility | Doesn't know |
|---|---|---|
| `camerino-model` | Profiles, global config, validation/normalization, geometry (bounds, snapping), undo/redo history, `SecretStore` port, shared color/YUV conversion spec | GTK, GL, FFI, async runtimes, keyring implementation |
| `camerino-contracts` | Shared types and traits crossing crate boundaries: pooled frames, GL→web handoff, injectable `Clock`, `CaptureBackend` (frame stream only), high-level `OutputBackend` sessions | Concrete backends, devices, GTK widgets |
| `camerino-testkit` | Dev-only doubles: fake capture backend, in-memory fake output backend and shared test clock | Production wiring, real devices, GTK widgets |
| `camerino-render` | OpenGL/EGL context, composition shaders, frame import/export, preview presentation primitives | Profiles, UI, capture protocols, output encoding |
| `camerino-capture` | Portal ScreenCast sessions, PipeWire and V4L2 capture producing frames | Scene composition, audio mixing, encoding |
| `camerino-audio` | Audio capture/monitoring, mixer thread, gate/compressor/RNNoise filters | Video, scenes, profile storage |
| `camerino-output` | Video/audio encoders, FLV/MP4 muxing, RTMP transport, recording/stream sinks | UI, scenes, capture, profile storage |
| `camerino-web` | WPE WebKit platform shim: Browser frame delivery, input/IME events, WPEClipboard bridge, native page-dialog signals and persistent shared WebKit network session | Engine orchestration, outputs, GTK widgets |
| `camerino-vision` | Dynamic ONNX Runtime C shim and person segmentation session (`Session::segment_rgb`) with the embedded MediaPipe Selfie Segmentation landscape model plus the external SHA-256-verified MODNet model and its curl-based downloader | GL, profiles, UI, capture protocols, output encoding |
| `camerino-engine` | Scene graph runtime, transitions, media/stinger playback, tick scheduling, output session orchestration | GTK widgets, host state, IPC/CLI, profile persistence policy |
| `camerino-host` | `App` state and profile actions, IPC server, tray, metrics/status formatting, secrets adapter, notifications, `GuiBridge` trait | GTK/GLib/libadwaita types, concrete GUI widgets; it talks to the GUI only through `GuiBridge` |
| `camerino-log` | `log::Log` implementation: file sink with size rotation, `CAMERINO_LOG` filter parsing, UTC line formatting and redaction helpers | GTK/GLib, profiles, engine state; only `camerino-app` depends on it |
| `camerino-gui` | GTK4/libadwaita window, canvas editor, inspector, mixer, dialogs, preview presentation, GTK `Application`/`MainLoop` runtime and confirmation dialogs; owns concrete `Ui` state | Composition wiring, backend construction, file persistence details |
| `camerino-app` | Composition root (`main.rs`): CLI, single-instance dispatch, logger installation, main-loop wiring, `GuiBridge` installation | Reimplementing domain, engine, host or UI logic |

Internal dependency rules:

- `camerino-model` has no internal dependencies; `camerino-contracts` may depend on `camerino-model` (it must not depend on any other workspace crate). Their external dependencies are limited to serialization crates (`serde`, `serde_json`, `toml`) and the `log` facade; they contain no `unsafe`, no build script and no FFI.
- `camerino-log` has no internal dependencies and is depended on only by `camerino-app`, which installs the logger in server processes. Other crates emit through the `log` facade directly and never depend on the logging implementation (`camerino-model`, `camerino-contracts` and `camerino-testkit` emit nothing).
- `camerino-host` must not depend on GTK/GLib crates (`gtk4`, `libadwaita`, `gio`, `glib`, `gdk4`); those stay in `camerino-gui`.
- Platform service crates (`camerino-render`, `camerino-capture`, `camerino-audio`, `camerino-output`, `camerino-web`, `camerino-vision`) depend internally only on `camerino-model` and `camerino-contracts`, never on each other.
- `camerino-engine` is the orchestration layer: it may depend on the platform service crates plus `camerino-model` and `camerino-contracts`. Engine state machines use `OutputBackend`/`CaptureBackend`/`Clock` trait objects (defaulting to `RealOutputBackend` and `PipeWireCaptureBackend`) and keep pure session handles (`RecordingHandle`, `StreamHandle`, transition timing) testable without GPU. It does not depend on host, GUI or app.
- `camerino-testkit` is a dev-only helper crate for `camerino-engine` tests and must not be depended on by production code.
- `camerino-host` depends on `camerino-model`, `camerino-contracts`, `camerino-engine` and the platform crates it manages. It has no GTK/GLib dependencies and never depends on `camerino-gui`; UI actions cross through the `GuiBridge` trait.
- `camerino-gui` owns the GTK runtime/UX and depends on `camerino-host`, `camerino-model`, `camerino-contracts`, `camerino-engine` preview types and render/capture helpers (`camerino-render`, `camerino-capture`). It never depends on `camerino-app`.
- `camerino-app` is the only composition root and may depend on any workspace crate. No workspace crate may depend on `camerino-app`.
- Build scripts (`build.rs`, `cc`, `pkg-config`) live only in the platform service crates; `camerino-model`, `camerino-contracts`, `camerino-engine`, `camerino-host`, `camerino-gui` and `camerino-app` have none.
- Optional Cargo features are not used: all crates always compile for this machine's stack. If a feature is ever introduced, `#[cfg(feature = ...)]` stays confined to `crates/camerino-app/src/wiring.rs` (or a `wiring/` directory).

Run `python3 scripts/check-boundaries.py` after moving code between crates or adding a dependency. The script is the executable version of this section, and `cargo test` enforces it through `crates/camerino-app/tests/boundaries.rs`.

## Path of an operation

Example: switching profile or applying an edit.

1. The UI (`camerino-gui`) translates the user intent into a call on `camerino-host`'s `App`; it never constructs backends directly.
2. `camerino-host` validates policy (for example, refusing a profile switch while any Output is active), persists the profile through `camerino-model`, and sends the new configuration to `camerino-engine`.
3. `camerino-engine` reconciles the requested configuration with running sources and output sessions using the platform crates (`capture`, `audio`, `render`, `output`, `web`). Platform crates stay independent of each other.
4. `camerino-render` imports frames and composes the Canvas; `camerino-gui` presents the preview surface handed to it through the `camerino-host` state.
5. Outputs consume the same composed Program signal. Recording and Stream session errors flow back as engine events; the host decides how to surface them (toast through `GuiBridge` or desktop notification).

## Testing seams

- Pure rules (validation, geometry, history) live in `camerino-model` and are tested without GTK, GL or hardware libraries.
- Orchestration state machines (reconnection, adaptive bitrate, transition pacing, output lifecycle) are tested with test doubles for backends and an injectable clock.
- Platform crates keep integration tests in `tests/`; hardware-independent scenarios spawn the `camerino` binary.
- `camerino-vision` tests load the system ONNX Runtime library and run the embedded MediaPipe Selfie Segmentation model on synthetic RGB frames; when `CAMERINO_ORT_LIB` names a missing library, session creation reports an error without crashing. Model specification, SHA-256 verification and the atomic download helper (`curl` against a local `file://` source) are tested directly, and the MODNet inference test runs when `modnet.onnx` is present or checks the missing-model error otherwise.
