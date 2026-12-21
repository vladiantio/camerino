# Rust + GTK4/libadwaita with the system FFmpeg as external encoder

The UI and engine are written in Rust with GTK4/libadwaita, and encoding, muxing and RTMP(S) streaming are delegated to a system `ffmpeg` process instead of linking libav. Linking libav would give a single binary but a much larger, slower-to-build one; the external process keeps Camerino's own binary in a few MB and uses the hardware encoders already available (NVENC/QSV/VAAPI).
