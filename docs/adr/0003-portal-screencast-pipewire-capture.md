# Universal capture through xdg-desktop-portal ScreenCast and PipeWire

Camerino captures monitors and windows exclusively through the ScreenCast portal (`xdg-desktop-portal-gnome` on niri), using DMA-BUF buffers when available and SHM as fallback; selections are remembered with restore tokens. Direct Wayland capture protocols only cover monitors on niri 26.04 and would require two capture paths; the portal covers both monitors and windows at the cost of depending on PipeWire and the portal dialog.
