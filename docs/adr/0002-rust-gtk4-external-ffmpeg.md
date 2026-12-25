# Rust + GTK4/libadwaita with the system FFmpeg as external encoder

The UI and engine are written in Rust with GTK4/libadwaita, and encoding, muxing and RTMP(S) streaming are delegated to a system `ffmpeg` process instead of linking libav. Linking libav would give a single binary but a much larger, slower-to-build one; the external process keeps Camerino's own binary in a few MB and uses the hardware encoders already available (NVENC/QSV/VAAPI).

Amended by ADR 0020–ADR 0024: the RTMP(S) transport, Stream audio encoding/FLV muxing, Recording audio and fragmented MP4 muxing, and Stream/Recording video encoding now run in-process (the last through NVENC/x264 C shims, including CQ/CRF mode for Own Recordings). No output path spawns the external `ffmpeg` process; it remains only for Media/Stinger decoding and probes.
