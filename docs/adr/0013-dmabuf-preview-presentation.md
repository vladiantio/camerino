# DMA-BUF preview presentation

The engine presents the on-screen Preview and Program panes by exporting each rendered preview target as a DMA-BUF from its EGL context and wrapping it in a `GdkDmabufTexture` for GTK, using a six-target ring per pane so a texture can stay held by GTK while the next frame renders into another slot. Exported formats and modifiers are validated against the GDK display's supported DMA-BUF formats; when export, validation or texture creation fails, or when GTK is forced to the Cairo renderer, Camerino falls back to the existing `glReadPixels` readback and `GdkMemoryTexture` path. Preview and Program panes update on a dedicated preview cadence capped by global `preview.fps` and the window monitor's refresh rate (60 Hz when unknown), independent of the Canvas frame rate, while the rest of the GTK UI keeps its slower tick. GTK's default GSK renderer is GL so the DMA-BUF texture is sampled on the GPU without a GPU-to-CPU-to-GPU round trip.

This amends ADR 0004. Considered alternatives were keeping the Cairo renderer with asynchronous PBO readback (still copies every frame through the CPU and is slower at full-resolution high-rate previews) and reducing the preview render resolution like OBS (rejected because preview sharpness must not depend on a reduced render resolution).

Amended by ADR 0025: export flushes the EGL context with `glFlush` instead of blocking on `glFinish`, relying on DMA-BUF implicit synchronization, and the preview ring has six targets.

Amended by ADR 0026: preview targets export as opaque `XB24/RGBX8` and are presented through `GtkGraphicsOffload` with device-pixel-aligned geometry so GTK can bypass GSK sampling; GSK and CPU readback remain automatic fallbacks.
