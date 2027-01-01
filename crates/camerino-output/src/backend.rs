use crate::output::{
    self, OutputHandle, RecordingSink, SharedAudioEncoder, SharedVideoEncoder, StreamSinkHandle,
    VideoSpec,
};
use camerino_contracts::clock::Clock;
use camerino_contracts::frame::VideoFrame;
use camerino_contracts::output::{
    OutputBackend, OutputKind, RecordingStart, StreamAudio, StreamSignals, StreamStart,
};
use camerino_model::config::{Profile, RecordingConfig, YuvConversionSpec};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct RealOutputBackend {
    own_recording: Option<OutputHandle>,
    shared_recording: Option<RecordingSink>,
    shared_recording_paused: bool,
    recording_conversion: Option<YuvConversionSpec>,
    shared_encoder: Option<SharedVideoEncoder>,
    shared_audio_encoder: Option<SharedAudioEncoder>,
    stream_sink: Option<StreamSinkHandle>,
    stream_conversion: Option<YuvConversionSpec>,
    stream_active: bool,
    next_sink_id: u64,
}

impl Default for RealOutputBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RealOutputBackend {
    pub fn new() -> Self {
        Self {
            own_recording: None,
            shared_recording: None,
            shared_recording_paused: false,
            recording_conversion: None,
            shared_encoder: None,
            shared_audio_encoder: None,
            stream_sink: None,
            stream_conversion: None,
            stream_active: false,
            next_sink_id: 1,
        }
    }

    fn next_sink_id(&mut self) -> u64 {
        let id = self.next_sink_id;
        self.next_sink_id += 1;
        id
    }

    /// Ensures a healthy shared AAC encoder exists, recreating it after an
    /// encoding failure. Returns true when a new encoder was created.
    fn ensure_shared_audio(&mut self, bitrate_kbps: u32) -> Result<bool, String> {
        let needs_new = self
            .shared_audio_encoder
            .as_ref()
            .is_none_or(|audio| audio.error().is_some());
        if !needs_new {
            return Ok(false);
        }
        if let Some(old) = self.shared_audio_encoder.take() {
            old.shutdown();
        }
        self.shared_audio_encoder = Some(SharedAudioEncoder::new(bitrate_kbps)?);
        Ok(true)
    }

    fn stop_shared_encoders(&mut self) {
        if let Some(mut encoder) = self.shared_encoder.take() {
            encoder.finish();
        }
        if let Some(audio) = self.shared_audio_encoder.take() {
            audio.shutdown();
        }
    }
}

impl OutputBackend for RealOutputBackend {
    fn validate_stream_url(&self, profile: &Profile) -> Result<(), String> {
        output::validate_stream_url(profile)
    }

    fn bitrate_ladder_kbps(&self, profile: &Profile) -> Vec<u32> {
        output::bitrate_ladder_kbps(profile.stream.bitrate_kbps)
    }

    fn stream_stall_timeout(&self, profile: &Profile) -> Duration {
        output::stream_stall_timeout(profile)
    }

    fn start_recording(
        &mut self,
        profile: &Profile,
        tracks: Vec<(String, String)>,
        clock: Arc<dyn Clock>,
    ) -> Result<RecordingStart, String> {
        if self.own_recording.is_some() || self.shared_recording.is_some() {
            return Err("Already recording".to_string());
        }
        if profile.recording.use_stream_encoder && self.shared_encoder.is_some() {
            return self.attach_shared_recording(profile, &profile.recording, tracks, clock);
        }
        let handle = output::start_recording_with_clock(profile, tracks, clock)?;
        let kind = handle.kind.clone();
        let conversion = handle.conversion;
        let audio_txs = handle.audio_txs.clone();
        self.own_recording = Some(handle);
        Ok(RecordingStart {
            kind,
            conversion,
            audio_txs,
            mixed_feed_id: output::next_audio_feed_id(),
            uses_stream_encoder: false,
        })
    }

    fn stop_recording(&mut self) -> Result<Option<PathBuf>, String> {
        if let Some(handle) = self.own_recording.take() {
            let OutputKind::Recording { path } = &handle.kind;
            let path = path.clone();
            self.recording_conversion = None;
            handle.stop();
            return Ok(Some(path));
        }
        if let Some(sink) = self.shared_recording.take() {
            let path = sink.path.clone();
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.stop(encoder);
            }
            if self.stream_sink.is_none() {
                self.stop_shared_encoders();
            }
            self.recording_conversion = None;
            return Ok(Some(path));
        }
        if self.shared_recording_paused {
            self.shared_recording_paused = false;
            if self.stream_sink.is_none() {
                self.stop_shared_encoders();
            }
        }
        Ok(None)
    }

    fn pause_recording(&mut self) -> Result<Option<PathBuf>, String> {
        if let Some(handle) = self.own_recording.as_mut() {
            handle.pause();
            return Ok(None);
        }
        if let Some(sink) = self.shared_recording.take() {
            let path = sink.path.clone();
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.stop(encoder);
            }
            self.shared_recording_paused = true;
            self.recording_conversion = None;
            return Ok(Some(path));
        }
        Err("Not recording".to_string())
    }

    fn resume_recording(
        &mut self,
        profile: &Profile,
        tracks: Vec<(String, String)>,
        clock: Arc<dyn Clock>,
    ) -> Result<Option<RecordingStart>, String> {
        if let Some(handle) = self.own_recording.as_mut() {
            handle.resume();
            return Ok(None);
        }
        let start = self.attach_shared_recording(profile, &profile.recording, tracks, clock)?;
        Ok(Some(start))
    }

    fn recording_error(&self) -> Option<String> {
        if self.shared_recording.is_some() || self.shared_recording_paused {
            if let Some(reason) = self
                .shared_audio_encoder
                .as_ref()
                .and_then(SharedAudioEncoder::error)
            {
                return Some(reason);
            }
        }
        self.own_recording
            .as_ref()
            .and_then(OutputHandle::error)
            .or_else(|| {
                self.shared_recording
                    .as_ref()
                    .and_then(RecordingSink::error)
            })
    }

    fn recording_conversion(&self) -> Option<YuvConversionSpec> {
        self.own_recording
            .as_ref()
            .map(|handle| handle.conversion)
            .or(self.recording_conversion)
    }

    fn start_stream(
        &mut self,
        profile: &Profile,
        stream_key: &str,
        _clock: Arc<dyn Clock>,
    ) -> Result<StreamStart, String> {
        output::validate_stream_url(profile)?;
        if self.stream_active {
            return Err("Already streaming".to_string());
        }
        let created_video = if self.shared_encoder.is_none() {
            let spec = VideoSpec::for_stream(profile);
            self.shared_encoder = Some(SharedVideoEncoder::new(spec)?);
            true
        } else {
            false
        };
        if let Err(reason) = self.ensure_shared_audio(profile.stream.audio_bitrate_kbps) {
            if created_video && self.shared_recording.is_none() {
                if let Some(mut encoder) = self.shared_encoder.take() {
                    encoder.finish();
                }
            }
            return Err(reason);
        }
        let sink_id = self.next_sink_id();
        let handle = {
            let encoder = self.shared_encoder.as_ref().unwrap();
            let audio = self.shared_audio_encoder.as_ref().unwrap();
            match output::spawn_stream_sink(profile, stream_key, encoder, audio, sink_id) {
                Ok(handle) => handle,
                Err(e) => {
                    if self.shared_recording.is_none() {
                        self.stop_shared_encoders();
                    }
                    return Err(e);
                }
            }
        };
        let encoder = self.shared_encoder.as_ref().unwrap();
        let spec = encoder.spec().clone();
        let conversion = spec.conversion();
        let audio_txs = handle.audio_txs.clone();
        let mixed_feed_id = self.shared_audio_encoder.as_ref().unwrap().feed_id();
        self.stream_sink = Some(handle);
        self.stream_conversion = Some(conversion);
        self.stream_active = true;
        Ok(StreamStart {
            conversion,
            audio_txs,
            mixed_feed_id,
            stall_timeout: output::stream_stall_timeout(profile),
            bitrate_kbps: spec.bitrate_kbps,
            audio_bitrate_kbps: profile.stream.audio_bitrate_kbps,
        })
    }

    fn stop_stream(
        &mut self,
        _profile: &Profile,
        keep_encoder_for_recording: bool,
        healthy: bool,
    ) -> Result<(), String> {
        self.stream_active = false;
        let sink = self.stream_sink.take();
        if let Some(encoder) = self.shared_encoder.as_ref() {
            if let Some(sink) = sink {
                if healthy {
                    sink.stop(encoder);
                } else {
                    sink.abort(encoder);
                }
            }
        }
        if keep_encoder_for_recording && self.shared_encoder.is_some() {
            return Ok(());
        }
        self.stop_shared_encoders();
        self.stream_conversion = None;
        Ok(())
    }

    fn stream_signals(
        &mut self,
        now: Instant,
        stall_timeout: Duration,
    ) -> Result<StreamSignals, String> {
        if let Some(reason) = self
            .shared_audio_encoder
            .as_ref()
            .and_then(SharedAudioEncoder::error)
        {
            return Err(reason);
        }
        let Some(sink) = self.stream_sink.as_mut() else {
            return Err("stream sink missing".to_string());
        };
        sink.check_health(now, stall_timeout)?;
        Ok(StreamSignals {
            started: sink.has_started(),
            dropped: sink.take_dropped_chunks(),
            pressure: sink.under_pressure(now),
        })
    }

    fn abort_stream_sink(&mut self) {
        let Some(sink) = self.stream_sink.take() else {
            return;
        };
        if let Some(encoder) = self.shared_encoder.as_ref() {
            sink.abort(encoder);
        }
    }

    fn reconnect_stream(&mut self, profile: &Profile, key: &str) -> Result<StreamAudio, String> {
        let sink_id = self.next_sink_id();
        self.ensure_shared_audio(profile.stream.audio_bitrate_kbps)?;
        let (handle, mixed_feed_id) = {
            let encoder = self
                .shared_encoder
                .as_ref()
                .ok_or_else(|| "shared encoder unavailable".to_string())?;
            let audio = self
                .shared_audio_encoder
                .as_ref()
                .ok_or_else(|| "shared audio encoder unavailable".to_string())?;
            let handle = output::spawn_stream_sink(profile, key, encoder, audio, sink_id)?;
            (handle, audio.feed_id())
        };
        let audio_txs = handle.audio_txs.clone();
        if audio_txs.is_empty() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                handle.abort(encoder);
            }
            return Err("stream audio pipeline missing".to_string());
        }
        self.stream_sink = Some(handle);
        self.stream_active = true;
        Ok(StreamAudio {
            audio_txs,
            mixed_feed_id,
        })
    }

    fn change_stream_bitrate(
        &mut self,
        profile: &Profile,
        key: &str,
        bitrate_kbps: u32,
        respawn_sink: bool,
    ) -> Result<Option<StreamAudio>, String> {
        let old_encoder = self
            .shared_encoder
            .take()
            .ok_or_else(|| "Shared encoder unavailable".to_string())?;
        let mut spec = old_encoder.spec().clone();
        spec.bitrate_kbps = bitrate_kbps;
        let new_encoder = SharedVideoEncoder::new(spec)?;
        if let Some(old_sink) = self.stream_sink.take() {
            old_sink.abort(&old_encoder);
        }
        old_encoder.stop();
        self.shared_encoder = Some(new_encoder);
        if !respawn_sink {
            return Ok(None);
        }
        self.ensure_shared_audio(profile.stream.audio_bitrate_kbps)?;
        let sink_id = self.next_sink_id();
        let (handle, mixed_feed_id, conversion) = {
            let encoder = self.shared_encoder.as_ref().unwrap();
            let audio = self.shared_audio_encoder.as_ref().unwrap();
            let handle = output::spawn_stream_sink(profile, key, encoder, audio, sink_id)?;
            (handle, audio.feed_id(), encoder.spec().conversion())
        };
        let audio_txs = handle.audio_txs.clone();
        if audio_txs.is_empty() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                handle.abort(encoder);
            }
            return Err("Stream audio pipeline missing".to_string());
        }
        self.stream_sink = Some(handle);
        self.stream_conversion = Some(conversion);
        Ok(Some(StreamAudio {
            audio_txs,
            mixed_feed_id,
        }))
    }

    fn detach_shared_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(sink) = self.shared_recording.take() else {
            return Ok(None);
        };
        let path = sink.path.clone();
        if let Some(encoder) = self.shared_encoder.as_ref() {
            sink.stop(encoder);
        }
        self.recording_conversion = None;
        Ok(Some(path))
    }

    fn attach_shared_recording(
        &mut self,
        _profile: &Profile,
        recording: &RecordingConfig,
        tracks: Vec<(String, String)>,
        _clock: Arc<dyn Clock>,
    ) -> Result<RecordingStart, String> {
        let sink_id = self.next_sink_id();
        let (sink, mixed_feed_id, conversion) = {
            let encoder = self
                .shared_encoder
                .as_ref()
                .ok_or_else(|| "Shared encoder unavailable".to_string())?;
            let audio = self
                .shared_audio_encoder
                .as_ref()
                .ok_or_else(|| "Shared audio encoder unavailable".to_string())?;
            if let Some(reason) = audio.error() {
                return Err(reason);
            }
            let sink =
                output::start_shared_recording_sink(recording, tracks, encoder, audio, sink_id)?;
            (sink, audio.feed_id(), encoder.spec().conversion())
        };
        let path = sink.path.clone();
        let audio_txs = sink.audio_txs.clone();
        if audio_txs.is_empty() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.stop(encoder);
            }
            return Err("Recording audio pipeline missing".to_string());
        }
        self.shared_recording = Some(sink);
        self.shared_recording_paused = false;
        self.recording_conversion = Some(conversion);
        Ok(RecordingStart {
            kind: OutputKind::Recording { path },
            conversion,
            audio_txs,
            mixed_feed_id,
            uses_stream_encoder: true,
        })
    }

    fn send_video(&mut self, spec: &YuvConversionSpec, frame: Arc<VideoFrame>) -> bool {
        let mut delivered = false;
        if let Some(handle) = self.own_recording.as_ref() {
            if !handle.is_paused() && handle.conversion == *spec {
                handle.send_video(frame.clone());
                delivered = true;
            }
        }
        if let Some(encoder) = self.shared_encoder.as_ref() {
            let shared_active = self.stream_active || self.shared_recording.is_some();
            if shared_active && encoder.spec().conversion() == *spec {
                encoder.send_video(frame);
                delivered = true;
            }
        }
        delivered
    }
}

impl Drop for RealOutputBackend {
    fn drop(&mut self) {
        if let Some(handle) = self.own_recording.take() {
            handle.stop();
        }
        if let Some(sink) = self.shared_recording.take() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.stop(encoder);
            }
        }
        if let Some(sink) = self.stream_sink.take() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.abort(encoder);
            }
        }
        if let Some(mut encoder) = self.shared_encoder.take() {
            encoder.finish();
            encoder.stop();
        }
        if let Some(audio) = self.shared_audio_encoder.take() {
            audio.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtmp::test_server::{FakeRtmpServer, ServerMode};
    use camerino_contracts::clock::system_clock;
    use camerino_contracts::output::OutputBackend;
    use std::fs;

    #[test]
    fn shared_audio_failure_stops_recording_and_reconnect_recreates_encoder() {
        let dir = std::env::temp_dir().join(format!(
            "camerino-shared-audio-error-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let server = FakeRtmpServer::start(ServerMode::Normal);
        let mut profile = Profile::default();
        profile.canvas.width = 320;
        profile.canvas.height = 180;
        profile.canvas.fps = 20;
        profile.stream.url = server.url("app");
        profile.stream.codec = "libx264".to_string();
        profile.stream.bitrate_kbps = 500;
        profile.stream.keyframe_seconds = 1;
        profile.recording.directory = dir.to_string_lossy().into_owned();
        profile.recording.filename_pattern = "shared-error.mp4".to_string();
        let mut backend = RealOutputBackend::new();
        let clock = system_clock();
        let start = backend
            .start_stream(&profile, "key", clock.clone())
            .unwrap();
        let rec = backend
            .start_recording(&profile, Vec::new(), clock.clone())
            .unwrap();
        assert_eq!(rec.mixed_feed_id, start.mixed_feed_id);
        let old_feed_id = rec.mixed_feed_id;
        let frame = Arc::new(VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]));
        for _ in 0..10 {
            backend.send_video(&start.conversion, Arc::clone(&frame));
            std::thread::sleep(Duration::from_millis(8));
        }
        backend
            .shared_audio_encoder
            .as_ref()
            .unwrap()
            .inject_error("boom");
        assert_eq!(backend.recording_error().as_deref(), Some("boom"));
        assert!(backend
            .stream_signals(Instant::now(), Duration::from_secs(5))
            .is_err());
        let _ = backend.stop_recording().unwrap();
        backend.abort_stream_sink();
        let reconnected = backend.reconnect_stream(&profile, "key").unwrap();
        assert!(!reconnected.audio_txs.is_empty());
        assert_ne!(reconnected.mixed_feed_id, old_feed_id);
        assert!(backend
            .shared_audio_encoder
            .as_ref()
            .unwrap()
            .error()
            .is_none());
        backend.stop_stream(&profile, false, true).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
