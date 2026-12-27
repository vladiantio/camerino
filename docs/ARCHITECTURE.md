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
  camerino-contracts/          shared types crossing crate boundaries: pooled
                               VideoFrame/FramePool and GlAccess handoff
  camerino-render/             OpenGL/EGL compositor (gl + gl_compositor.c),
                               image/text rendering helpers (render_util)
  camerino-capture/            portal ScreenCast, PipeWire and V4L2 camera (C shims)
  camerino-audio/              PipeWire/Pulse capture and monitoring, mixer,
                               filters (pulse.c, RNNoise)
  camerino-output/             encoders (NVENC/x264/AAC), MP4, RTMP, output sinks
                               (video_encoder_shim.c)
  camerino-web/                WPE WebKit platform shim (wpe_platform.c)
  camerino-app/                binary crate `camerino`; composition root and
                               wiring, lifecycle, IPC, tray, GTK UI, engine
                               orchestration, media/stinger, secrets, metrics
scripts/
  check-boundaries.py          verifies the crate dependency rules below
```

Planned crates, in extraction order:

```text
  camerino-engine/             scene orchestration, transitions, media, tick
  camerino-gui/                GTK4/libadwaita interface
```

Until `camerino-engine` and `camerino-gui` are extracted, their code lives inside
`camerino-app`, which wires the platform crates directly. Splitting them moves
the remaining cross-crate traits into `camerino-contracts` and breaks the UI ↔
application cycle.

The binary name stays `camerino`; only the package location changes (`cargo install --path crates/camerino-app`).

## Boundaries

| Crate | Responsibility | Doesn't know |
|---|---|---|
| `camerino-model` | Profiles, global config, validation/normalization, geometry (bounds, snapping), undo/redo history, `SecretStore` port | GTK, GL, FFI, async runtimes, keyring implementation |
| `camerino-contracts` | Traits and plain types crossing crate boundaries: capture, audio, encoder/output sinks, clock, engine events/commands, preview frames, secret store | Concrete backends, devices, GTK widgets |
| `camerino-render` | OpenGL/EGL context, composition shaders, frame import/export, preview presentation primitives | Profiles, UI, capture protocols, output encoding |
| `camerino-capture` | Portal ScreenCast sessions, PipeWire and V4L2 capture producing frames | Scene composition, audio mixing, encoding |
| `camerino-audio` | Audio capture/monitoring, mixer thread, gate/compressor/RNNoise filters | Video, scenes, profile storage |
| `camerino-output` | Video/audio encoders, FLV/MP4 muxing, RTMP transport, recording/stream sinks | UI, scenes, capture, profile storage |
| `camerino-web` | WPE WebKit platform shim and browser source frame delivery | Engine orchestration, outputs |
| `camerino-engine` | Scene graph runtime, transitions, media/stinger playback, tick scheduling, output session orchestration | GTK widgets, concrete capture/audio/web backends (uses contracts), IPC/CLI |
| `camerino-gui` | GTK4/libadwaita window, canvas editor, inspector, mixer, dialogs | Concrete engine/platform services, file persistence details |
| `camerino-app` | Composition root (`wiring.rs`), lifecycle, single-instance IPC, CLI, tray, secrets adapter, metrics | Reimplementing domain or service logic |

Internal dependency rules:

- `camerino-model` and `camerino-contracts` have no internal dependencies. Their external dependencies are limited to serialization crates (`serde`, `serde_json`, `toml`); they contain no `unsafe`, no build script and no FFI.
- Platform service crates (`camerino-render`, `camerino-capture`, `camerino-audio`, `camerino-output`, `camerino-web`) depend internally only on `camerino-model` and `camerino-contracts`, never on each other.
- `camerino-engine` depends internally only on `camerino-model`, `camerino-contracts` and `camerino-render`.
- `camerino-gui` depends internally only on `camerino-model` and `camerino-contracts`. The app passes a controller/handle to the UI instead of the UI importing the app crate, which avoids a UI ↔ application cycle.
- `camerino-app` is the only composition root and may depend on any workspace crate. No workspace crate may depend on `camerino-app`.
- Build scripts (`build.rs`, `cc`, `pkg-config`) live only in the platform service crates; `camerino-model`, `camerino-contracts`, `camerino-engine`, `camerino-gui` and `camerino-app` have none.
- Optional Cargo features are not used: all crates always compile for this machine's stack. If a feature is ever introduced, `#[cfg(feature = ...)]` stays confined to `crates/camerino-app/src/wiring/`.

Run `python3 scripts/check-boundaries.py` after moving code between crates or adding a dependency. The script is the executable version of this section.

## Path of an operation

Example: switching profile or applying an edit.

1. The UI (or CLI/IPC in `camerino-app`) translates the user intent into a command and never touches backends directly.
2. `camerino-app` validates policy (for example, refusing a profile switch while any Output is active), persists the profile through `camerino-model`, and sends the new configuration to the engine through the contracts.
3. `camerino-engine` reconciles the requested configuration with running sources and output sessions. It requests work from capture/audio/web/output backends through traits, so those crates stay independent of each other.
4. `camerino-render` imports frames and composes the Canvas; `camerino-gui` only presents the preview surface handed to it.
5. Outputs consume the same composed Program signal. Recording and Stream session errors flow back as engine events; the app decides how to surface them.

## Testing seams

- Pure rules (validation, geometry, history) live in `camerino-model` and are tested without GTK, GL or hardware libraries.
- Orchestration state machines (reconnection, adaptive bitrate, transition pacing, output lifecycle) are tested with test doubles for backends and an injectable clock.
- Platform crates keep integration tests in `tests/`; hardware-independent scenarios spawn the `camerino` binary.
