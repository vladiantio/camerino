# UI toolkit alternatives to GTK for Camerino

Date: 2026-12-25

Question: could replacing GTK4/libadwaita with another UI toolkit reduce Camerino's
CPU and GPU usage, including the on-screen Preview/Program presentation?

## Bottom line

A toolkit swap is not the cheapest or most reliable way to reduce CPU or GPU use in
Camerino. Most of the work that scales with video is already outside GTK: capture,
scene composition, output conversion/encoding, and the compositor (`niri`). GTK only
draws the control surface and samples the Preview/Program textures that the engine
already exports as DMA-BUFs.

Before replacing GTK, there are two GTK-native features/optimisations that target the
preview path directly:

1. **`GtkGraphicsOffload`** (since GTK 4.14, available in the GTK 4.24 used here). It
   passes a child's DMA-BUF content to the Wayland compositor as a subsurface, bypassing
   GSK rendering. Wrapping the Preview/Program pictures in it can remove the GSK sample
   and the GSK redraw/damage triggered by each preview frame (and the extra Cairo
   overlay redraw), and allows compositor direct scanout in fullscreen cases. (Subject
   to the offload constraints listed below; verify with `GDK_DEBUG=offload,dmabuf`.)
2. **Remove copies and stalls in Camerino's own presentation path**: render preview
   directly into the DMA-BUF ring slot instead of rendering to `preview_target` and then
   copying it; stop calling `glFinish()` on every export; avoid redrawing the Cairo
   overlay on every preview frame; avoid re-rendering the Program pane in Studio Mode
   when only Preview changed; and replace the 4 ms polling timer + 33 Hz whole-profile
   clone with event-driven ticks.

These changes keep GTK and its native integration (Wayland IME, accessibility, file
dialogs, libadwaita controls) and should recover more CPU/GPU than a rewrite for much
less risk.

If a toolkit replacement is still considered:

- **GPUI** (Zed's framework, standalone 0.3.0 since 9 December 2026, Apache-2.0) is the
  most capable new Rust-native option for desktop integration on Linux: Wayland with
  xdg-shell and layer-shell, text-input-v3 IME, AccessKit/AT-SPI, portals for file
  dialogs, fractional scaling and system notifications, rendered through wgpu
  (Vulkan/GLES). It is pre-1.0 and low-level (no full widget kit). For Camerino the
  blocker is preview presentation: public `RenderImage` is CPU BGRA pixels uploaded into
  a GPU sprite atlas, and the only external-surface element (`surface()`) is macOS-only
  and ignored by the wgpu renderer. Linux preview would need CPU readback + upload, or
  fork/upstream external wgpu texture/DMA-BUF support.
- **Slint** is the lightest Rust-native candidate and has a software renderer that can
  reduce GPU use for *static UI chrome*. It can wrap an existing OpenGL texture
  (`BorrowedOpenGLTextureBuilder`) or a wgpu texture, but only inside Slint's own
  rendering context/device; it has no DMA-BUF import, so Camerino's separate NVIDIA EGL
  context would still need sharing/interop or a CPU round trip. It also has a
  GPLv3 / attribution-or-paid desktop licensing model to evaluate against MIT.
- **Qt 6 / Qt Quick** is the most complete alternative for desktop integration (Qt
  documents Wayland, RHI, and StatusNotifierItem tray support), but its GPU scene graph
  (RHI) is not inherently lighter than GSK, it adds a large C++/QML stack and footprint,
  and zero-copy preview requires custom native-texture/RHI work: Qt can wrap existing
  GL/Vulkan RGBA textures (`QSGOpenGLTexture::fromNative` /
  `QSGVulkanTexture::fromNative`) on the render thread, and its multimedia stack
  imports DMA-BUF via GStreamer, but Camerino's own EGL context still needs interop.
  Qt Widgets are software-rasterized by default. CXX-Qt itself says it is in early
  development and its API changes frequently.
- **Iced** (`wgpu`) and **egui** (immediate mode) are GPU/redraw-oriented and have weaker
  desktop integration; egui in particular re-lays out and re-tessellates the UI on each
  repaint, which is a poor match for a UI that repaints whenever a live preview frame
  arrives.
- **Xilem/Masonry + Vello**, **Flutter Linux** (still embedded in GTK), **Avalonia**
  (.NET/Skia), and **Electron/Tauri** (Tauri requires WebKitGTK on Linux; Electron
  bundles Chromium) are either experimental, heavier, or not GTK-free/Rust-native.
- **A custom Wayland + EGL UI** (or a Slint/custom renderer sharing the engine's GL
  context) is the only architecture that can structurally remove both the ring copy and
  GSK/other-toolkit compositing. It is also a large, risky build: text, IME, clipboard,
  accessibility, window decorations, dialogs, layouts, widgets and theming all become
  Camerino's responsibility. The saved GPU bandwidth is a small fraction of total system
  GPU work because `niri` still composites a windowed UI.

Recommendation: **keep GTK**, first implement and measure `GtkGraphicsOffload` plus the
presentation/tick optimisations, and only prototype a non-GTK toolkit if profiling
shows GTK/GSK itself (not engine rendering, export or `niri`) exceeds the budget.

## What GTK costs in Camerino today

Current measured footprint (README, target machine):

- release binary ~7.1 MiB (budget ≤ 10 MB)
- idle GUI ~70 MB PSS, no Browser/Media sources (budget ≤ 100 MB)
- 1080p60 NVENC recording, static scene, ~7 % total CPU on the 12-thread i5-11400H
  (budget ≤ 15 %)

So all three budgets are already met; the question is headroom, not a current failure.

### Preview presentation path (code-level)

1. Main loop asks for preview updates at `min(preview.fps, monitor refresh)`; default
   `480×300`, `30 fps` (`src/main.rs`, `src/gui.rs::preview_frame_interval`).
2. `Engine::render_previews` (`src/engine/mod.rs:2962`) returns early only when neither
   `preview_dirty`, pending capture/media frames, browser changes, nor an active
   transition exist. In Studio Mode it renders **both** `preview_target` and
   `program_preview_target` on every call (`include_program = studio`).
3. `PreviewDmabufRing::export` (`src/engine/mod.rs:466`) acquires a free slot, then
   **copies** `preview_target` into that slot with `draw_target_ex`. Export itself calls
   `glFinish()` in `camerino_gl_target_export_dmabuf` (`src/engine/gl_compositor.c:930`).
4. `tick_preview` (`src/gui.rs:5939`) wraps the exported fd in a `GdkDmabufTexture` and
   sets it on a `GtkPicture`; `GSK_RENDERER=gl` (the unified GL renderer in GTK 4.24) is
   selected by default in `src/main.rs:71`.
5. GTK's `GtkPicture` lives under a `GtkOverlay` with the Cairo-drawn `editor_overlay`
   on top (`src/gui.rs:4670`). Every preview frame also calls
   `editor_overlay.queue_draw()` (`src/gui.rs:6027`), even when selection/guides did not
   change.
6. `niri` composites the GTK window to the display. That compositor work is outside
   Camerino's own metrics and remains under any toolkit.

Per-pane GPU/CPU work that scales with preview framerate is therefore:

```text
scene composition (engine, preview resolution)
  + copy preview_target -> export ring slot (GPU pass)
  + glFinish / cross-context sync (CPU stall)
  + GSK sampling/redraw of the DMA-BUF pane (GPU pass)
  + Cairo overlay snapshot/upload (CPU + GPU, every preview frame)
  + niri compositing (GPU/display)
```

At the default `480×300@30`, an RGBA frame is 0.58 MB (≈17 MB/s); at `1920×1080@60`,
it is 8.3 MB (≈498 MB/s) per pane, doubled in Studio Mode. These are illustrative
bandwidth figures (not measurements), but they show why the presentation pipeline
matters mostly at large preview boxes, high preview FPS, Studio Mode, or when DMA-BUF
falls back to `glReadPixels`.

### Costs that are not GTK's

- The 4 ms GLib timeout (`src/main.rs:102`) wakes the process ~250 times/s even when
  idle; `tick_ui` runs every 30 ms and clones the whole `Profile` at 33 Hz
  (`src/gui.rs:6031-6085`). This is Camerino's loop, not a GTK requirement; an event-driven
  loop and borrowing instead of cloning would cut idle wakeups/CPU under any toolkit.
- Capture, browser, media decode, compositing, YUV conversion and encoders are engine
  work and do not change with the UI toolkit.
- In Studio Mode, the Program pane is re-rendered with Preview on every dirty preview
  frame, even if Program itself did not change.

### GTK features already designed for this preview path

**`GtkGraphicsOffload`** (GTK 4.14+): "Bypasses gsk rendering by passing the content of
its child directly to the compositor." GTK automatically falls back to normal rendering
when offload is not possible. Constraints from GTK docs: Wayland/Linux only, content
must be a rectangular DMA-BUF texture without clipping/rounded corners, alpha
translucency, non-scale/translate transforms, or filters such as opacity/grayscale; the
compositor must advertise the format/modifier. Controls drawn on top are supported by
placing the subsurface below the main surface with a transparent hole. In fullscreen
with no overlay, the compositor can use direct scanout, bypassing the GPU for display.
Relevant caveats for Camerino: the preview picture currently uses `ContentFit::Contain`
(potential letterbox clipping) and the exported RGBA8 target may carry an alpha channel
in its DRM fourcc; either can block offload. `GDK_DEBUG=offload` and `GDK_DEBUG=dmabuf`
reveal whether it actually engages. This needs a small prototype, not a rewrite.

**Renderer choice**: GTK 4.24's `gl` is the unified GL renderer; GTK's blog notes the
unified renderers prioritize correctness and were not faster than the old GL renderer
yet. `GSK_RENDERER=vulkan` is the other GPU path and could be benchmarked against `gl`,
while `GSK_RENDERER=cairo` forces CPU rendering and Camerino's CPU-readback preview
fallback, so it reduces RAM/GPU only by moving work onto the CPU and stalls.

## Alternatives compared

Legend: "preview zero-copy" means the toolkit can display engine-rendered GPU frames
without a CPU round trip using built-in APIs.

| Option | Rendering model | Preview zero-copy | Desktop/Wayland integration | Rust fit | Expected CPU/GPU vs GTK | Verdict |
|---|---|---|---|---|---|---|
| **GTK 4.24 + GtkGraphicsOffload + engine fixes** | Retained widgets, GSK GL/Vulkan; offload subsurface for dmabuf | Yes, built-in (GdkDmabufTexture + GtkGraphicsOffload) | Native: Wayland, IME, accessibility, portals/dialogs, libadwaita | Excellent (existing code) | Lower app-side preview GPU/CPU; retains current RAM | **Recommended first step** |
| **GPUI 0.3** | Hybrid immediate/retained; wgpu 31 (Vulkan/GLES) on Linux; redraw on notify/frame request | Linux `RenderImage` = CPU BGRA uploaded to sprite atlas; `surface()`/`paint_surface` macOS-only and ignored by WGPU renderer | xdg-shell + layer-shell, text-input-v3 IME, AccessKit/AT-SPI, portal dialogs/notifications, fractional scaling; no tray | Native Rust, Apache-2.0; pre-1.0; standalone repo since Dec 2026; Zed/Delta production | UI on wgpu/Vulkan; preview needs CPU readback/upload or custom renderer interop; no evidence of lower UI CPU/GPU | Watch/prototype only; preview zero-copy missing |
| **Slint 1.19** | Retained declarative; software (dirty-region), FemtoVG GL/wgpu, Skia, Vello | No DMA-BUF import; `BorrowedOpenGLTextureBuilder` (same window GL context) or wgpu `Image::try_from(Texture)` | Winit Wayland; AccessKit default; tray via `ksni`; no native file picker; no layer-shell | Native Rust; GPLv3 / attribution-or-paid / commercial | Software cuts UI GPU but needs CPU readback for video; GPU backends similar; context interop needed | Lightest rewrite, preview interop and license caveats |
| **Qt 6.12 / Qt Quick** | Retained scene graph via RHI (OpenGL/Vulkan/software); QWidget software raster | Wrap existing GL/Vulkan RGBA texture via `QSG*Texture::fromNative`; GStreamer imports dmabuf; no direct external dmabuf import in QML | Very complete: Wayland, AT-SPI, dialogs, tray (StatusNotifierItem), IME | C++ core; CXX-Qt 0.10 (early, API churn) or qmetaobject | Scene graph not clearly lighter; adds large Qt/QML runtime; preview needs context/RHI interop | Mature fallback, high cost/risk |
| **Iced 0.14** | Retained/reactive (Elm); wgpu default + tiny-skia fallback; redraws on update/request | `image` widget takes CPU pixels; custom `Shader` widget can sample app-owned wgpu texture views | Winit Wayland; IME added; AccessKit post-0.14; tray/layer-shell external crates | Native Rust, MIT | wgpu overhead/VRAM, full view work on updates; no built-in texture sharing with engine EGL | Not justified for CPU/GPU |
| **egui / eframe 0.38** | Immediate mode; wgpu default or glow; repaint on input/request | Registers native `wgpu::TextureView` (Rgba8Unorm) or glow texture; still needs shared device/context | Winit Wayland; optional AccessKit; no native menus/tray; `rfd`/portal dialogs | Native Rust, MIT/Apache-2.0 | Reactive when idle, but full UI layout/tessellation on every repaint; with live preview likely higher CPU | Bad fit for this app |
| **Xilem/Masonry 0.5 + Vello** | Reactive retained; Vello imaging/GPU compute on wgpu | Xilem `image` widget does not support GPU-resident textures; lower-level Vello can register textures | Winit Wayland; AccessKit + Parley text; no dialogs/tray | Native Rust, Apache-2.0; alpha APIs | GPU-heavy/experimental; no evidence of lower use | Not production-ready |
| **Flutter 3.50 Linux** | Dart/Flutter; Linux embedder uses GTK3; Impeller OpenGL default, software fallback | `FlTextureRegistrar`/`FlTextureGL` exposes GL texture names; engine's GL context interop needed | GTK3 owns windows/IME/ATK; GTK4 embedder draft; plugins for tray/file picker | Not Rust | Does not remove GTK; heavier runtime | Reject |
| **Avalonia 12.2** | .NET retained/Skia; native Wayland via EGL (opt-in, experimental) | `compositor.ImportGpuImage` accepts Linux DmaBuf/VulkanOpaqueFd | Native Wayland experimental; StatusNotifierItem tray; portal picker; AT-SPI incomplete on Wayland | C#/.NET, MIT; no official Rust bindings | GPU interop exists, but wrong runtime/language and immature Wayland | Reject |
| **Electron / Tauri** | Chromium or system WebKitGTK via web UI | No direct engine texture path without web-engine integration | Tauri on Linux requires WebKitGTK; Electron bundles Chromium | Rust backend only (Tauri) | Web engine adds substantial CPU/RAM/GPU; no preview win | Reject |
| **Custom Wayland + EGL/GLES UI** (wayland-client + EGL/GBM, Smithay client toolkit 0.21 or winit) | Own renderer, can share context or import dmabuf; winit xdg-shell only, SCTK adds layer-shell | Full control; EGL imports dmabuf via `EGL_EXT_image_dma_buf_import`; wgpu dmabuf import single-plane, multi-plane pending | Must build IME, accessibility, CSD, dialogs, clipboard, text, widgets | Native Rust, high effort | Only path that removes copy + toolkit compositing; `niri` still composites; large savings uncertain | Long-term only if GTK share proven too large |

### Candidate notes

- **GPUI** is the most interesting newcomer, but has a specific gap for Camerino's
  preview. On Linux 0.3.0 selects the `gpui_platform_linux` backend and the
  `gpui_renderer_wgpu` renderer (wgpu 31 with Vulkan and GLES features; the older
  Zed/Blade design shown in older blog posts is no longer what the standalone Linux
  crate uses). Its Wayland backend binds xdg-shell, wlr-layer-shell, viewporter,
  fractional-scale, xdg-decoration and text-input-v3; AccessKit AT-SPI is wired in;
  file dialogs go through xdg-desktop-portal (`ashpd`) and notifications through
  `notify-rust`. That is substantially better desktop integration than Iced or egui.
  The preview problem is explicit in the 0.3.0 source: the image element paints an
  `Arc<RenderImage>` whose data is CPU BGRA pixels (`image::Frame`) that GPUI uploads
  into its sprite atlas; `Window::paint_image` inserts a `PolychromeSprite`. The
  external-surface API (`elements::surface()` / `Window::paint_surface`) is compiled
  only for macOS/iOS (`CVPixelBuffer`), and `gpui_renderer_wgpu` explicitly skips
  `PrimitiveBatch::Surfaces` ("Surfaces are macOS-only for video playback and are not
  implemented by the WGPU renderer"). There is no public "wrap my wgpu texture"
  primitive in the `gpui` crate. So a Linux live preview today would read back the
  engine's GL frame to CPU, hand BGRA bytes to `RenderImage`, and re-upload/drop images
  each frame, or require a GPUI renderer fork/upstream API for external textures and
  DMA-BUF import. That loses the current `GdkDmabufTexture` + `GtkGraphicsOffload`
  zero-copy path and reintroduces per-frame stalls.
  GPU placement is another wrinkle: GPUI's wgpu adapter selection prioritizes the
  compositor's GPU (from linux-dmabuf feedback) over a discrete GPU, with an optional
  `GPUI_DEVICE_ID` filter. On this Intel UHD + NVIDIA hybrid machine, GPUI could pick
  the Intel adapter while Camerino's engine runs on the NVIDIA render node, making
  sharing even harder. GPUI's UI rendering happens through a separate wgpu
  device/swapchain; its on-demand redraw and Taffy layout are efficient for editor-like
  UIs, but there is no evidence it beats GSK on a mostly static control panel, and
  live preview would force a full GPUI frame at preview cadence.
  Maturity and integration cost: README marks GPUI pre-1.0 with possible breaking API
  changes every release and no fixed MSRV. It is low-level: buttons, text inputs and
  editors are built from `div`/custom elements in examples; there is no official
  libadwaita-style widget kit. It has no tray (Camerino already uses `ksni`, so that
  could be kept), accessibility roles/names/tab stops are manual, and 6,400 lines of
  GTK UI would be rewritten. Apache-2.0 is license-compatible with MIT. Verdict:
  promising and worth a small prototype only if Camerino is willing to own a GPUI
  external-texture integration or if preview cost can tolerate readback; not a
  drop-in lower-CPU/GPU replacement today.
- **Slint** has the clearest "low footprint" story, but its renderers determine the
  trade-off. Software rendering keeps GPU idle (and does dirty-region updates), but
  means CPU rasterization and a CPU round trip for preview frames (or SHM/upload to
  `niri`), sacrificing the current zero-copy DMA-BUF path. FemtoVG/Skia are GPU
  renderers like GSK. Slint can wrap an existing OpenGL texture
  (`BorrowedOpenGLTextureBuilder`) only if it belongs to Slint's current window GL
  context, or accept a `wgpu::Texture` in the wgpu integration; neither imports
  Camerino's DMA-BUF from its separate render-node EGL context without sharing/interop.
  Slint also has AccessKit on by default and a Linux tray via `ksni`, but no built-in
  native file picker. Its GPLv3 / royalty-free-with-attribution / commercial licensing
  needs review for an MIT project.
- **Qt 6** is the only alternative with comparable desktop completeness (Wayland,
  AT-SPI accessibility, dialogs, StatusNotifierItem tray, Wayland text-input IME; native
  file dialog on Linux needs the GTK platform theme). Qt Quick's scene graph is
  GPU-accelerated and retained; it will not magically use less GPU than GSK. Qt's
  GStreamer backend imports DMA-BUF as EGLImages, and `QSGOpenGLTexture::fromNative` /
  `QSGVulkanTexture::fromNative` wrap existing GL/Vulkan RGBA textures on the render
  thread, so interop is possible but must be written against Camerino's engine context.
  Qt Widgets are software-rasterized by default and unsuitable as a GPU preview path.
  CXX-Qt describes itself as early development with frequent API changes; qmetaobject
  is another maintained option. Qt libraries plus QML/C++ runtime add footprint, which
  must be checked against the 100 MB PSS budget rather than assumed. Qt licensing
  (LGPLv3/GPLv3/commercial depending on module) also needs review.
- **Iced** 0.14 added reactive rendering (redraws after updates rather than every
  vsync), a custom `Shader` widget that can sample an app-owned wgpu texture, and IME
  support; tray, layer-shell and accessibility (AccessKit landed post-0.14) remain
  external or incomplete, and the standard `image` widget takes CPU pixels. Sharing
  Camerino's EGL texture with wgpu still needs interop.
- **egui** 0.38 is reactive rather than a continuous game loop, and can register a
  native wgpu `TextureView` (`Rgba8Unorm`) or glow texture. But it is immediate-mode:
  on every repaint it re-lays out and re-tessellates the whole UI. If a live 30–60 fps
  preview requests a repaint each frame, that is continuous CPU work for a mostly static
  interface. It lacks GTK's native menus/tray/dialog/accessibility integration.
- **Xilem/Masonry** 0.5 is still alpha, though it now has a retained widget tree,
  AccessKit and Parley text. Its default Vello compute renderer needs compute shaders,
  and the Xilem `image` widget explicitly does not support GPU-resident textures yet, so
  a live preview would need custom painting or CPU upload.
- **Flutter Linux** 3.50 embeds its view in GTK3 (the official Linux embedder creates
  `GtkApplicationWindow`/`GtkWindow` around `FlView`; a GTK4 embedder is still a draft),
  so it cannot be a GTK-free option without custom embedder work. `FlTextureRegistrar` /
  `FlTextureGL` can expose GL texture names, but that requires C++ engine context
  integration; it also adds a Dart runtime.
- **Avalonia** 12.2 is C#/.NET with a Skia compositor; its native Wayland backend is
  opt-in/experimental, though it has `compositor.ImportGpuImage` for Linux DMA-BUF /
  Vulkan opaque FDs and StatusNotifierItem tray support. Wrong language/runtime for a
  Rust engine today.
- **Electron/Tauri** move the UI into a web engine (Chromium, or WebKitGTK on Linux for
  Tauri), adding a large runtime and IPC layer for no preview-path benefit.
- **Custom Wayland + EGL** is the "no toolkit" upper bound: render widgets and preview in
  one EGL context, export the whole window as one dmabuf `wl_buffer`, attach/commit with
  damage. It removes the copy into the export ring, GSK sampling, and GTK's main loop.
  It still hands the buffer to `niri`, which composites/page-flips, and it still needs a
  UI renderer; building a full inspector/mixer/preferences UI, IME, accessibility and
  dialogs is far larger than Camerino's 6,400-line GTK UI file. EGL imports DMA-BUF via
  `EGL_EXT_image_dma_buf_import`; wgpu's DMA-BUF import is single-plane as of late 2026
  (multi-plane is pending), so a wgpu UI would need custom multi-plane work for YUV
  video. Smithay's client toolkit provides xdg-shell, layer-shell and input primitives;
  winit exposes xdg-shell only. It is only attractive if the UI were intentionally
  reduced to a tiny custom overlay and the preview became the dominant surface.

## Recommended sequence

1. **Measure attribution before changing toolkits.** Compare Preview disabled vs enabled,
   Studio Mode vs single canvas, `480×300@30` vs `1080p@60`, static vs live source, and
   `GSK_RENDERER=gl` vs `vulkan`. Sample Camerino CPU/GPU (`nvidia-smi`, `/proc`), plus
   `niri` separately so compositor GPU is visible. Use `perf` on the main thread to split
   engine render, export/`glFinish`, GSK draw, overlay Cairo, and tick work. `niri`'s
   `toggle-debug-tint` shows whether direct scanout is active; `wp_presentation_feedback`
   `zero_copy` is the protocol-level signal, remembering that GL compositing counts as a
   copy even when sampling the client buffer directly. Note that niri's primary-plane
   direct scanout is enabled by default while overlay-plane scanout is opt-in, and
   fractional scaling can prevent scanout.
2. **Try `GtkGraphicsOffload`** around the Preview and Program `GtkPicture`s (keeping
   fallback). Run with `GDK_DEBUG=offload,dmabuf` to see whether niri/NVIDIA allows
   offload; if `ContentFit::Contain` or alpha blocks it, prototype an aspect-matched
   opaque picture/target. This is the closest GTK-native equivalent to a custom
   subsurface and leaves the engine untouched.
3. **Cut presentation work inside Camerino** regardless of toolkit:
   - render preview directly into a free DMA-BUF ring slot (no `preview_target` copy);
   - re-render only the dirty pane in Studio Mode (cache Program/Preview separately);
   - redraw `editor_overlay` only on selection/drag/transition changes, not every frame;
   - replace per-export `glFinish()` with a properly synchronised fence/ring (only if
     driver/protocol correctness is verified);
   - make the main loop event-driven and avoid cloning the whole Profile at 33 Hz.
4. **Then consider GPUI or Slint** if a Rust-native rewrite is still wanted. GPUI has
   the stronger Linux desktop integration (layer-shell, IME, AccessKit, portals) and a
   permissive license, but its missing Linux external-texture/DMA-BUF path is a hard
   gate: prototype a minimal GPUI window fed by engine frames and measure readback/upload
   cost, or budget for a renderer fork/upstream change. Slint is the lighter rewrite
   option with its own license/preview-interop caveats. Treat Qt 6 as the
   mature-but-heavy option and custom Wayland/EGL as a last resort.

## Open questions / verification needed

- Does `GtkGraphicsOffload` engage with Camerino's current exported fourcc/modifier on
  niri 26.04 + NVIDIA GTX 1650, with the Cairo overlay above it? Measure before/after.
- What share of Camerino's GPU time is engine composition vs export copy vs GSK vs
  `niri`? Not measured in this report; the code path identifies candidates, not their
  percentages.
- Is `glFinish()` in `camerino_gl_target_export_dmabuf` removable with explicit
  EGL/GL sync and Wayland/DMA-BUF implicit fences on this NVIDIA driver? Needs a
  correctness test under rapid resize/transition/Studio Mode.
- Does `GSK_RENDERER=vulkan` improve or regress gl→Vulkan DMA-BUF import on this
  machine? Benchmark only; default to `gl` while the engine is GL.
- For GPUI: would a renderer fork/upstream patch for external wgpu textures/DMA-BUF be
  viable, and which adapter does GPUI choose on this Intel + NVIDIA machine with niri
  (compositor-GPU hint vs `GPUI_DEVICE_ID`)? A minimal readback+upload prototype at
  `480×300@30` and `1080p@60` would quantify the regression versus `GtkGraphicsOffload`.

## Sources

- Camerino code: `src/main.rs`, `src/gui.rs`, `src/engine/mod.rs`, `src/engine/gl.rs`,
  `src/engine/gl_compositor.c`, `docs/adr/0004-own-gpu-compositor-opengl-egl-studio-mode.md`,
  `docs/adr/0013-dmabuf-preview-presentation.md`, `docs/adr/0014-gpu-output-conversion.md`,
  `README.md` (footprint, preview settings).
- GTK docs, `GtkGraphicsOffload` (GTK 4.14+):
  https://docs.gtk.org/gtk4/class.GraphicsOffload.html
- GTK docs, `GdkDmabufTexture` / `GdkDmabufTextureBuilder`:
  https://docs.gtk.org/gdk4/class.DmabufTexture.html ,
  https://docs.gtk.org/gdk4/class.DmabufTextureBuilder.html
- GTK Development Blog, "Introducing graphics offload" (2023-11-15):
  https://blog.gtk.org/2023/11/15/introducing-graphics-offload/
- GTK Development Blog, "New renderers for GTK" (2024-01-28):
  https://blog.gtk.org/2024/01/28/new-renderers-for-gtk/
- GTK Development Blog, "Graphics offload revisited" (2024-04-17):
  https://blog.gtk.org/2024/04/17/graphics-offload-revisited/
- GTK source (graphics offload widget and subsurface setup):
  https://github.com/GNOME/gtk/blob/main/gtk/gtkgraphicsoffload.c
- Slint docs, "Backends & Renderers":
  https://slint.dev/latest/docs/slint/guide/backends-and-renderers/backends_and_renderers
- Qt Quick docs, "Scene Graph" and "RHI Under QML":
  https://doc.qt.io/qt-6/qtquick-visualcanvas-scenegraph.html ,
  https://doc.qt.io/qt/qtquick-scenegraph-rhiunderqml-example.html
- Qt docs, "Scene Graph Adaptations" (RHI/software):
  https://doc.qt.io/qt-6.3/qtquick-visualcanvas-adaptations.html
- Iced 0.14 crate features (wgpu + tiny-skia, Wayland/X11):
  https://docs.rs/crate/iced/0.14.0/features
- egui project README (immediate mode / repaint model):
  https://github.com/emilk/egui
- Xilem project (experimental Rust UI framework, Masonry + Vello):
  https://github.com/linebender/xilem
- Flutter Linux embedder API source (GTK window/application embedding):
  https://api.flutter.dev/linux-embedder/fl__application_8cc_source.html
- Tauri prerequisites (Linux requires `libwebkit2gtk-4.1-dev` and related stacks):
  https://v2.tauri.app/start/prerequisites/
- Qt `QSystemTrayIcon` (StatusNotifierItem on Linux):
  https://doc.qt.io/qt-6/qsystemtrayicon.html
- CXX-Qt README (early development, frequent API changes; qmetaobject comparison):
  https://github.com/KDAB/cxx-qt
- niri design principles (direct scanout with fully visible surfaces/subsurfaces):
  https://niri-wm.github.io/niri/Development%3A-Design-Principles.html
- niri debug options (`toggle-debug-tint`, direct scanout):
  https://github.com/niri-wm/niri/wiki/Configuration:-Debug-Options
- Wayland `linux-dmabuf` v6 and `presentation-time` `zero_copy`:
  https://wayland.app/protocols/linux-dmabuf-v1 ,
  https://wayland.app/protocols/presentation-time
- Slint `BorrowedOpenGLTextureBuilder` and wgpu texture import:
  https://docs.slint.dev/latest/docs/rust/slint/struct.BorrowedOpenGLTextureBuilder ,
  https://docs.slint.dev/latest/docs/rust/slint/wgpu_30
- Iced 0.14 release (reactive rendering, shader widget, IME):
  https://github.com/iced-rs/iced/releases/tag/0.14.0
- egui-wgpu `register_native_texture`:
  https://github.com/emilk/egui/blob/main/crates/egui-wgpu/src/renderer.rs
- Xilem image view (GPU-resident textures unsupported):
  https://github.com/linebender/xilem/blob/main/xilem_masonry/src/view/image.rs
- Avalonia 12.2.1 release and Linux guide:
  https://github.com/AvaloniaUI/Avalonia/releases/tag/12.2.1 ,
  https://docs.avaloniaui.net/docs/platform-specific-guides/linux
- Qt native texture wrappers:
  https://doc.qt.io/qt-6/qnativeinterface-qsgopengltexture.html ,
  https://doc.qt.io/qt-6/qsgtexture.html
- Flutter `FlTextureGL` and Linux view renderer:
  https://github.com/flutter/flutter/blob/master/engine/src/flutter/shell/platform/linux/public/flutter_linux/fl_texture_gl.h ,
  https://github.com/flutter/flutter/blob/master/engine/src/flutter/shell/platform/linux/fl_view.cc
- Smithay client toolkit, wgpu DMA-BUF multi-plane issue:
  https://github.com/Smithay/client-toolkit ,
  https://github.com/gfx-rs/wgpu/issues/9801
- GPUI site and API docs:
  https://gpui.rs/ , https://docs.rs/gpui/0.3.0/gpui/
- GPUI standalone announcement (9 Dec 2026, Apache-2.0, crates.io):
  https://zed.dev/blog/gpui-own-repository
- GPUI Linux support (Wayland/X11 features, Vulkan/OpenGL, portal dialogs):
  https://gpui.rs/docs/platforms/linux/
- GPUI accessibility (AccessKit; Linux AT-SPI wired in Wayland/X11):
  https://gpui.rs/docs/app/accessibility/
- GPUI 0.3.0 source (crate inspected locally): `gpui-0.3.0/src/elements/surface.rs`,
  `src/elements/img.rs`, `src/window.rs` (`paint_image`, macOS-only `paint_surface`),
  `src/platform/layer_shell.rs`; `gpui_renderer_wgpu-0.3.0/src/wgpu_context.rs`
  (compositor GPU hint / `GPUI_DEVICE_ID`), `src/wgpu_renderer.rs` (surfaces skipped;
  wgpu 31); `gpui_platform_linux-0.3.0/src/linux/wayland/client.rs` (text-input-v3,
  layer-shell, dmabuf feedback), `src/linux/platform.rs` (portal file chooser,
  notifications). Crates: https://crates.io/crates/gpui ,
  https://crates.io/crates/gpui_renderer_wgpu ,
  https://crates.io/crates/gpui_platform_linux
