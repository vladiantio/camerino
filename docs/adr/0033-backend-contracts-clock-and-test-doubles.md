# Backend contracts, injectable clock and deterministic doubles

Starting step 6 (test doubles and integration scenarios), the engine still constructed capture and output resources directly and used `Instant::now()` throughout handles and state machines. That prevented deterministic tests of recording/streaming/transition behaviour without GPU, PipeWire or network.

Decisions:

- `camerino-contracts` depends on `camerino-model` and hosts the shared traits: `Clock` (`SystemClock` for production, `ManualClock` for tests), `CaptureBackend` (only the frame-producing stream boundary; portal selection and V4L2 controls stay concrete), and a high-level `OutputBackend` that owns encoders, shared-encoder reuse, muxers, RTMP/recording sinks and reconnects. `RealOutputBackend` lives in `camerino-output`; `PipeWireCaptureBackend` lives in `camerino-capture`.
- `Engine` holds `Box<dyn OutputBackend>` and `Arc<dyn CaptureBackend>` (with `new_with_deps`/`new_with_clock` and compatible `new`) and no longer holds `SharedVideoEncoder`, `RecordingSink` or `StreamSinkHandle` directly. `RecordingHandle` and `StreamHandle` are pure state + injected `Clock`; transition timing uses the injected clock.
- `History::record_at` is public and the host `App` records edits with its injected `Clock`; core metrics/status functions already accept `now` where practical. Real-time audio worker threads and GTK timers keep their wall-clock timing.
- A new dev-only `camerino-testkit` crate provides `FakeCaptureBackend`, an in-memory `FakeOutputBackend` (scripted stream signals, recording errors, bitrate/reconnect tracking) and re-exports `ManualClock`. Deterministic engine tests cover history coalescing, transition timing, recording lifecycle and stream reconnect/adaptive bitrate without constructing `Engine`/`GlEngine`.
- `camerino-app/src/wiring.rs` becomes the single composition point for GTK runtime, `GuiBridge` installation and the main loop; `main.rs` keeps CLI parsing/dispatch.
- Boundary checks are a gate: `crates/camerino-app/tests/boundaries.rs` runs `scripts/check-boundaries.py` during `cargo test`; the script enforces the `contracts → model` allowance, forbids GTK/GLib deps in `camerino-host`, platform lateral independence and platform-only build scripts. CLI integration tests live in `crates/camerino-app/tests/cli.rs` with isolated config/runtime directories and no GTK server.
