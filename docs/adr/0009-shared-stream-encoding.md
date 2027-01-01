# Share the stream's video encoding with recordings by default

When a Recording starts while a Stream is active and `recording.use_stream_encoder` is enabled (the default, including for existing profiles that omit the key), the Recording reuses the Stream's encoded video instead of encoding the same frames a second time. The Recording follows the Stream's codec, resolution, FPS, CBR bitrate, keyframe interval and encoder options (preset, tune, encoder profile, B-frames, multipass, look-ahead and adaptive quantization), which ties local recording quality to the stream bitrate; the setting can be disabled per profile to encode the Recording independently again. Audio is still encoded separately for the Recording (AAC 192 kbps and optional separate audio tracks), because its settings and extra tracks are independent of the Stream and audio encoding is cheap. The choice is made only when the Recording starts: a Recording already running before the Stream starts keeps its own encoder, and no file switches encoder mid-stream.

The Stream encoder is a standalone shared video stage that emits MPEG-TS video to independent mux sinks. The Stream sink copies the encoded video to FLV/RTMP and encodes its own audio; the Recording sink copies the encoded video to fragmented MP4 and encodes its own audio, attaching at the next keyframe. The shared encoder lives as long as either output needs it: stopping or losing the Stream does not interrupt the Recording, which keeps the inherited stream video settings until it stops, and a later Stream can reattach to the same encoder without re-encoding. In Stream Encoder Reuse mode, pausing a Recording finalizes the current file and emits `RecordingSaved`; resuming opens a new file at the next keyframe, so each segment is an independent recording and the elapsed timer restarts per file.

Considered alternatives were keeping one independent encoder per Output (simpler, but doubles video encoding, pipe bandwidth and color conversion while streaming and recording) and letting one ffmpeg `tee` muxer own both outputs (cannot start, pause or stop a Recording independently without restarting the Stream, and couples output lifetimes).

Amended by ADR 0021 (the shared encoder emits FLV tags and the Stream sink runs in-process) and ADR 0022 (the Recording sink encodes its audio and muxes fragmented MP4 in-process).

Amended by ADR 0023: the shared video encoder runs in-process through NVENC/x264 FFI instead of an `ffmpeg` process.

Amended by ADR 0029: Recording and Stream both use the Canvas resolution and frame rate, so Stream Encoder Reuse no longer inherits resolution or FPS from the Stream.

Amended by ADR 0051: Stream Encoder Reuse also reuses the Stream's AAC audio encoding for the mixed recording track (and encodes separate tracks at the stream's audio bitrate), sharing a standalone audio encoder that survives Stream stop, reconnect and adaptive bitrate changes.
