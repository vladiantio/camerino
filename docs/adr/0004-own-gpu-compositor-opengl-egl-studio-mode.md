# Own GPU compositor on OpenGL/EGL with Studio Mode

Scene composition, transitions and preview use a custom Rust engine on OpenGL/EGL that owns its EGL display on the NVIDIA render node (GBM/DRM). The engine imports capture, browser and media frames as DMA-BUF/EGLImages when possible, falling back to shared memory, and the GTK4 UI presents the engine's preview output. FFmpeg filters cannot provide live editing or smooth transitions, and wgpu/Vulkan adds weight and dependencies. Studio Mode keeps separate Preview and Program canvases and transitions explicitly between scenes.
