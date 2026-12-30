# Preview responsiveness while Outputs are active

The Preview used to stutter while a Recording or Stream was active because every preview DMA-BUF export called `glFinish()` in `camerino_gl_target_export_dmabuf()`. That ran on the GTK main thread and waited for all pending work in the engine's EGL context, including the Output Program render, GPU YUV conversion and PBO readback queued by the same main-loop iteration. It also defeated the asynchronous PBO readback described in ADR 0015.

Export initially switched to `glFlush()`, but GSK could then sample the ring before the GPU copy finished and briefly show stale content. ADR 0042 keeps `glFinish()` for ring-export correctness while moving steady-state rendering into an early render phase with roughly 50 ms of slack before a lightweight presentation tick, so Output GPU work no longer sits on the preview commit path. Each preview ring has six targets instead of three to tolerate GTK holding textures longer under GPU load.

Two preview update issues are fixed alongside this. When an active Output causes `Engine::tick()` to upload pending capture frames, it marks `preview_dirty` so `render_previews()` does not skip rendering frames it no longer sees as pending. Outside Studio Mode, without a transition, when the Program target has just been rendered for the active Output from the current profile and scene, the Preview copies the Program target at preview resolution instead of compositing the scene a second time; `program_target_fresh` is invalidated on profile, scene, cut and transition changes.

x264's thread count is now bounded by default to keep CPU for the GTK main thread: `x264_threads` is an optional key in both `[recording]` and `[stream]` (`EncoderConfig`), shown in Preferences **Encoder options** only for `libx264` as **Threads (0 = auto)**. Absent or `0` resolves to `max(1, logical CPUs / 2)`; explicit values must be `1..=64`. The resolved count is passed to `x264_param_t.i_threads` in the C shim.

Amended by ADR 0026: Preview/Program presentation now uses `GtkGraphicsOffload` over opaque DMA-BUF targets with device-pixel-aligned geometry.

Amended by ADR 0042: engine and UI ticking run below GTK redraw priority, Preview/Program are rendered ahead of a lightweight presentation tick (Transitions still drive from the frame clock), and `glFinish()` is back inside the off-commit-path render phase; control requests stay on a default-priority timer and audio device polling moved off the GTK main thread.
