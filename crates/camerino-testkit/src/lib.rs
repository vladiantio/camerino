use camerino_contracts::capture::{
    CaptureBackend, CaptureRequest, CaptureStream, CpuFrameCallback, DmaFrameCallback,
};
use camerino_contracts::clock::Clock;
use camerino_contracts::frame::VideoFrame;
use camerino_contracts::output::{
    OutputBackend, OutputKind, RecordingStart, StreamAudio, StreamSignals, StreamStart,
};
use camerino_model::config::{Profile, RecordingConfig, YuvConversionSpec};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static NEXT_FAKE_FEED_ID: AtomicU64 = AtomicU64::new(1);

fn next_fake_feed_id() -> u64 {
    NEXT_FAKE_FEED_ID.fetch_add(1, Ordering::Relaxed)
}

pub use camerino_contracts::clock::ManualClock;

#[derive(Default)]
struct FakeCaptureState {
    starts: usize,
    stops: usize,
    last_request: Option<CaptureRequest>,
    cpu_callback: Option<CpuFrameCallback>,
    dma_callback: Option<DmaFrameCallback>,
}

#[derive(Clone, Default)]
pub struct FakeCaptureBackend {
    state: Arc<Mutex<FakeCaptureState>>,
}

struct FakeCaptureStream {
    state: Arc<Mutex<FakeCaptureState>>,
}

impl CaptureStream for FakeCaptureStream {
    fn stop(&mut self) {
        self.state.lock().unwrap().stops += 1;
    }
}

impl FakeCaptureBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn starts(&self) -> usize {
        self.state.lock().unwrap().starts
    }

    pub fn stops(&self) -> usize {
        self.state.lock().unwrap().stops
    }

    pub fn last_request(&self) -> Option<CaptureRequest> {
        self.state.lock().unwrap().last_request.clone()
    }

    pub fn emit_cpu_frame(&self, data: &[u8], width: u32, height: u32, stride: i32, fourcc: u32) {
        let guard = self.state.lock().unwrap();
        if let Some(callback) = guard.cpu_callback.as_ref() {
            callback(data, width, height, stride, fourcc);
        }
    }

    pub fn emit_rgba_frame(&self, width: u32, height: u32, pixel: [u8; 4]) {
        let mut data = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..width as usize * height as usize {
            data.extend_from_slice(&pixel);
        }
        self.emit_cpu_frame(&data, width, height, width as i32 * 4, 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn emit_dma_frame(
        &self,
        fd: i32,
        width: u32,
        height: u32,
        stride: i32,
        offset: u32,
        fourcc: u32,
        modifier: u64,
    ) {
        let guard = self.state.lock().unwrap();
        if let Some(callback) = guard.dma_callback.as_ref() {
            callback(fd, width, height, stride, offset, fourcc, modifier);
        }
    }
}

impl CaptureBackend for FakeCaptureBackend {
    fn start_capture(
        &self,
        request: CaptureRequest,
        cpu_callback: CpuFrameCallback,
        dma_callback: DmaFrameCallback,
    ) -> Result<Box<dyn CaptureStream>, String> {
        let mut state = self.state.lock().unwrap();
        state.starts += 1;
        state.last_request = Some(request);
        state.cpu_callback = Some(cpu_callback);
        state.dma_callback = Some(dma_callback);
        Ok(Box::new(FakeCaptureStream {
            state: self.state.clone(),
        }))
    }
}

#[derive(Default)]
pub struct FakeOutputState {
    pub recording: Option<FakeRecording>,
    pub recording_paused: bool,
    pub recording_uses_stream_encoder: bool,
    pub recording_starts: usize,
    pub recording_stops: usize,
    pub recording_pauses: usize,
    pub recording_resumes: usize,
    pub stream_conversion: Option<YuvConversionSpec>,
    pub stream_active: bool,
    pub stream_starts: usize,
    pub stream_stops: usize,
    pub reconnect_attempts: usize,
    pub bitrate_changes: Vec<u32>,
    pub video_frames: Vec<usize>,
    pub stream_signals: VecDeque<Result<StreamSignals, String>>,
    pub recording_error: Option<String>,
    pub reconnect_error: Option<String>,
    pub last_stream_key: Option<String>,
}

pub struct FakeRecording {
    pub path: PathBuf,
    pub conversion: YuvConversionSpec,
    pub frames: usize,
}

#[derive(Clone, Default)]
pub struct FakeOutputBackend {
    state: Arc<Mutex<FakeOutputState>>,
    keep_receivers: Arc<Mutex<Vec<Receiver<Vec<f32>>>>>,
    next_path: Arc<Mutex<u64>>,
}

fn conversion_for(profile: &Profile) -> YuvConversionSpec {
    YuvConversionSpec {
        width: profile.canvas.width,
        height: profile.canvas.height,
        color_space: profile.color_space,
        color_range: profile.color_range,
    }
}

impl FakeOutputBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_state<R>(&self, f: impl FnOnce(&FakeOutputState) -> R) -> R {
        f(&self.state.lock().unwrap())
    }

    pub fn with_state_mut<R>(&self, f: impl FnOnce(&mut FakeOutputState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }

    pub fn push_stream_signals(&self, signal: Result<StreamSignals, String>) {
        self.state.lock().unwrap().stream_signals.push_back(signal);
    }

    pub fn set_recording_error(&self, error: Option<String>) {
        self.state.lock().unwrap().recording_error = error;
    }

    pub fn set_reconnect_error(&self, error: Option<String>) {
        self.state.lock().unwrap().reconnect_error = error;
    }

    fn next_recording(&self) -> (PathBuf, Vec<Sender<Vec<f32>>>) {
        let n = {
            let mut next = self.next_path.lock().unwrap();
            *next += 1;
            *next
        };
        let (tx, rx) = mpsc::channel();
        self.keep_receivers.lock().unwrap().push(rx);
        (
            PathBuf::from(format!("/tmp/camerino-fake-recording-{n}.mp4")),
            vec![tx],
        )
    }
}

impl OutputBackend for FakeOutputBackend {
    fn validate_stream_url(&self, profile: &Profile) -> Result<(), String> {
        if profile.stream.url.trim().is_empty() {
            return Err("Stream URL is not configured".to_string());
        }
        Ok(())
    }

    fn bitrate_ladder_kbps(&self, profile: &Profile) -> Vec<u32> {
        let configured = profile.stream.bitrate_kbps.max(300);
        let mut ladder = vec![configured];
        let mut current = configured;
        while current > 300 && ladder.len() < 5 {
            let floor = (current * 7 / 10).max(300);
            if floor == current {
                break;
            }
            current = floor;
            ladder.push(current);
        }
        ladder
    }

    fn stream_stall_timeout(&self, _profile: &Profile) -> Duration {
        Duration::from_secs(5)
    }

    fn start_recording(
        &mut self,
        profile: &Profile,
        _tracks: Vec<(String, String)>,
        _clock: Arc<dyn Clock>,
    ) -> Result<RecordingStart, String> {
        let mut state = self.state.lock().unwrap();
        if state.recording.is_some() {
            return Err("Already recording".to_string());
        }
        let conversion = state
            .stream_conversion
            .filter(|_| profile.recording.use_stream_encoder && state.stream_active)
            .unwrap_or_else(|| conversion_for(profile));
        let (path, audio_txs) = self.next_recording();
        let uses_stream_encoder = profile.recording.use_stream_encoder && state.stream_active;
        state.recording = Some(FakeRecording {
            path: path.clone(),
            conversion,
            frames: 0,
        });
        state.recording_paused = false;
        state.recording_uses_stream_encoder = uses_stream_encoder;
        state.recording_starts += 1;
        Ok(RecordingStart {
            kind: OutputKind::Recording { path },
            conversion,
            audio_txs,
            mixed_feed_id: next_fake_feed_id(),
            uses_stream_encoder,
        })
    }

    fn stop_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let mut state = self.state.lock().unwrap();
        let Some(recording) = state.recording.take() else {
            return Ok(None);
        };
        state.recording_stops += 1;
        state.recording_paused = false;
        Ok(Some(recording.path))
    }

    fn pause_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let mut state = self.state.lock().unwrap();
        if state.recording.is_none() {
            return Err("Not recording".to_string());
        }
        state.recording_pauses += 1;
        if state.recording_uses_stream_encoder {
            let path = state.recording.take().map(|rec| rec.path);
            state.recording_paused = true;
            Ok(Some(path.unwrap_or_default()))
        } else {
            state.recording_paused = true;
            Ok(None)
        }
    }

    fn resume_recording(
        &mut self,
        profile: &Profile,
        _tracks: Vec<(String, String)>,
        _clock: Arc<dyn Clock>,
    ) -> Result<Option<RecordingStart>, String> {
        let mut state = self.state.lock().unwrap();
        if !state.recording_uses_stream_encoder {
            if state.recording.is_none() {
                return Err("Not recording".to_string());
            }
            state.recording_resumes += 1;
            state.recording_paused = false;
            return Ok(None);
        }
        let conversion = state
            .stream_conversion
            .unwrap_or_else(|| conversion_for(profile));
        let (path, audio_txs) = self.next_recording();
        state.recording = Some(FakeRecording {
            path: path.clone(),
            conversion,
            frames: 0,
        });
        state.recording_paused = false;
        state.recording_resumes += 1;
        Ok(Some(RecordingStart {
            kind: OutputKind::Recording { path },
            conversion,
            audio_txs,
            mixed_feed_id: next_fake_feed_id(),
            uses_stream_encoder: true,
        }))
    }

    fn recording_error(&self) -> Option<String> {
        self.state.lock().unwrap().recording_error.clone()
    }

    fn recording_conversion(&self) -> Option<YuvConversionSpec> {
        self.state
            .lock()
            .unwrap()
            .recording
            .as_ref()
            .map(|rec| rec.conversion)
    }

    fn start_stream(
        &mut self,
        profile: &Profile,
        stream_key: &str,
        _clock: Arc<dyn Clock>,
    ) -> Result<StreamStart, String> {
        let mut state = self.state.lock().unwrap();
        if state.stream_active {
            return Err("Already streaming".to_string());
        }
        let conversion = conversion_for(profile);
        let (tx, rx) = mpsc::channel();
        self.keep_receivers.lock().unwrap().push(rx);
        state.stream_conversion = Some(conversion);
        state.stream_active = true;
        state.stream_starts += 1;
        state.last_stream_key = Some(stream_key.to_string());
        Ok(StreamStart {
            conversion,
            audio_txs: vec![tx],
            mixed_feed_id: next_fake_feed_id(),
            stall_timeout: Duration::from_secs(5),
            bitrate_kbps: profile.stream.bitrate_kbps,
            audio_bitrate_kbps: profile.stream.audio_bitrate_kbps,
        })
    }

    fn stop_stream(
        &mut self,
        _profile: &Profile,
        _keep_encoder_for_recording: bool,
        _healthy: bool,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.stream_active {
            state.stream_active = false;
            state.stream_stops += 1;
        }
        Ok(())
    }

    fn stream_signals(
        &mut self,
        _now: Instant,
        _stall_timeout: Duration,
    ) -> Result<StreamSignals, String> {
        let mut state = self.state.lock().unwrap();
        if let Some(signal) = state.stream_signals.pop_front() {
            return signal;
        }
        if !state.stream_active {
            return Err("stream sink missing".to_string());
        }
        Ok(StreamSignals {
            started: true,
            dropped: false,
            pressure: false,
        })
    }

    fn abort_stream_sink(&mut self) {
        // The fake keeps the logical stream active while its sink is detached.
    }

    fn reconnect_stream(&mut self, _profile: &Profile, key: &str) -> Result<StreamAudio, String> {
        let mut state = self.state.lock().unwrap();
        state.reconnect_attempts += 1;
        if let Some(error) = state.reconnect_error.clone() {
            return Err(error);
        }
        if !state.stream_active {
            return Err("shared encoder unavailable".to_string());
        }
        state.last_stream_key = Some(key.to_string());
        let (tx, rx) = mpsc::channel();
        self.keep_receivers.lock().unwrap().push(rx);
        Ok(StreamAudio {
            audio_txs: vec![tx],
            mixed_feed_id: next_fake_feed_id(),
        })
    }

    fn change_stream_bitrate(
        &mut self,
        _profile: &Profile,
        _key: &str,
        bitrate_kbps: u32,
        respawn_sink: bool,
    ) -> Result<Option<StreamAudio>, String> {
        let mut state = self.state.lock().unwrap();
        state.bitrate_changes.push(bitrate_kbps);
        if !respawn_sink {
            return Ok(None);
        }
        let (tx, rx) = mpsc::channel();
        self.keep_receivers.lock().unwrap().push(rx);
        Ok(Some(StreamAudio {
            audio_txs: vec![tx],
            mixed_feed_id: next_fake_feed_id(),
        }))
    }

    fn detach_shared_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let mut state = self.state.lock().unwrap();
        if !state.recording_uses_stream_encoder {
            return Ok(None);
        }
        let path = state.recording.take().map(|rec| rec.path);
        Ok(path)
    }

    fn attach_shared_recording(
        &mut self,
        profile: &Profile,
        _recording: &RecordingConfig,
        _tracks: Vec<(String, String)>,
        _clock: Arc<dyn Clock>,
    ) -> Result<RecordingStart, String> {
        let mut state = self.state.lock().unwrap();
        let conversion = state
            .stream_conversion
            .unwrap_or_else(|| conversion_for(profile));
        let (path, audio_txs) = self.next_recording();
        state.recording = Some(FakeRecording {
            path: path.clone(),
            conversion,
            frames: 0,
        });
        state.recording_uses_stream_encoder = true;
        state.recording_paused = false;
        Ok(RecordingStart {
            kind: OutputKind::Recording { path },
            conversion,
            audio_txs,
            mixed_feed_id: next_fake_feed_id(),
            uses_stream_encoder: true,
        })
    }

    fn send_video(&mut self, spec: &YuvConversionSpec, frame: Arc<VideoFrame>) -> bool {
        let mut state = self.state.lock().unwrap();
        let mut delivered = false;
        let len = frame.data().len();
        if !state.recording_paused {
            if let Some(recording) = state.recording.as_mut() {
                if recording.conversion == *spec {
                    recording.frames += 1;
                    delivered = true;
                }
            }
        }
        if state.stream_active && state.stream_conversion == Some(*spec) {
            delivered = true;
        }
        if delivered {
            state.video_frames.push(len);
        }
        delivered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_capture_emits_frames_and_counts_stream_lifecycle() {
        let backend = FakeCaptureBackend::new();
        let frames = Arc::new(Mutex::new(Vec::new()));
        let received = frames.clone();
        let stream = backend
            .start_capture(
                CaptureRequest {
                    remote_fd: None,
                    target_id: Some(42),
                    target_object: String::new(),
                    modifiers: Vec::new(),
                    width_hint: 640,
                    height_hint: 360,
                    fixed_format: None,
                },
                Box::new(move |data, w, h, stride, fourcc| {
                    received
                        .lock()
                        .unwrap()
                        .push((data.len(), w, h, stride, fourcc));
                }),
                Box::new(|_, _, _, _, _, _, _| {}),
            )
            .unwrap();
        backend.emit_rgba_frame(2, 2, [255, 0, 0, 255]);
        assert_eq!(frames.lock().unwrap().as_slice(), &[(16, 2, 2, 8, 1)]);
        let mut stream = stream;
        stream.stop();
        assert_eq!(backend.starts(), 1);
        assert_eq!(backend.stops(), 1);
        assert_eq!(backend.last_request().unwrap().target_id, Some(42));
    }

    #[test]
    fn fake_output_models_recording_and_stream_sessions_in_memory() {
        let backend = FakeOutputBackend::new();
        let mut backend_mut = backend.clone();
        let profile = Profile::default();
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Instant::now()));
        let start = backend_mut
            .start_recording(&profile, Vec::new(), clock.clone())
            .unwrap();
        assert_eq!(backend.with_state(|s| s.recording_starts), 1);
        let spec = start.conversion;
        let frame = VideoFrame::new(vec![0; 16]);
        assert!(backend_mut.send_video(&spec, frame.clone()));
        assert_eq!(
            backend.with_state(|s| s.recording.as_ref().unwrap().frames),
            1
        );
        assert!(backend_mut.pause_recording().unwrap().is_none());
        assert!(!backend_mut.send_video(&spec, frame));
        assert!(backend_mut
            .resume_recording(&profile, Vec::new(), clock)
            .unwrap()
            .is_none());
        assert_eq!(backend.with_state(|s| s.recording_resumes), 1);
        let path = backend_mut.stop_recording().unwrap().unwrap();
        assert!(path.to_string_lossy().contains("fake-recording"));
        assert_eq!(backend.with_state(|s| s.recording_stops), 1);
    }

    #[test]
    fn fake_output_stream_signals_are_scripted() {
        let backend = FakeOutputBackend::new();
        let mut backend_mut = backend.clone();
        let profile = Profile::default();
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new(Instant::now()));
        backend_mut.start_stream(&profile, "key", clock).unwrap();
        backend.push_stream_signals(Ok(StreamSignals {
            started: true,
            dropped: true,
            pressure: false,
        }));
        let signals = backend_mut
            .stream_signals(Instant::now(), Duration::from_secs(5))
            .unwrap();
        assert!(signals.dropped);
    }
}
