# Troubleshooting

- **Monitor/Window selection** opens the desktop portal picker; the selection is persisted with a restore token. If a stored token is rejected it is cleared and an error notification is shown; pick the source again.
- **Stream key / keyring errors**: if starting a Stream or saving the Stream Key reports a locked or unavailable desktop keyring, unlock your login keyring (or make sure a Secret Service provider such as `gnome-keyring` is running on the session bus) and try again. Camerino never prompts to unlock it and never falls back to storing the key in plaintext.
- **Browser source rendering on NVIDIA**: if WebKit's Skia compositor misbehaves, try `WEBKIT_SKIA_ENABLE_CPU_RENDERING=1` or `WEBKIT_USE_SKIA_FOR_COMPOSITION=0`.
- **Transparent WebM in Browser sources**: GStreamer's VA-API VP9 alpha decoder (`vavp9alphadecodebin`) produces corrupt frames on this machine, so Camerino lowers its rank through `GST_PLUGIN_FEATURE_RANK`; WebKit falls back to the software VP9 alpha decoder (`vp9alphadecodebin`) while any existing `GST_PLUGIN_FEATURE_RANK` entries are preserved.
- **Renderer / memory**: Camerino selects `GSK_RENDERER=gl` by default so GTK presents the engine's preview textures zero-copy through DMA-BUF and `GtkGraphicsOffload`; if offload cannot attach (for example on an unsupported surface), GTK falls back to GSK rendering automatically. Export `GSK_RENDERER=cairo` to use the lower-memory software renderer, in which case the preview falls back to CPU readback.
- **Debug helpers**: `CAMERINO_DEBUG=1` (verbose diagnostics), `CAMERINO_RENDER_NODE=/dev/dri/renderD128` (pick another EGL render node), `CAMERINO_CONFIG_DIR=/path` (isolated config directory for testing).
- Headless process logs: `~/.local/state/camerino/camerino.log`.
