use crate::clock::Clock;
use crate::frame::VideoFrame;
use camerino_model::config::{Profile, RecordingConfig, YuvConversionSpec};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum OutputKind {
    Recording { path: PathBuf },
}

/// Information and audio endpoints returned when a recording starts or resumes.
#[derive(Clone, Debug)]
pub struct RecordingStart {
    pub kind: OutputKind,
    pub conversion: YuvConversionSpec,
    pub audio_txs: Vec<Sender<Vec<f32>>>,
    pub mixed_feed_id: u64,
    pub uses_stream_encoder: bool,
}

/// Audio endpoints returned when a Stream sink is recreated.
#[derive(Clone, Debug)]
pub struct StreamAudio {
    pub audio_txs: Vec<Sender<Vec<f32>>>,
    pub mixed_feed_id: u64,
}

/// Snapshot of stream sink health signals for one poll.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamSignals {
    pub started: bool,
    pub dropped: bool,
    pub pressure: bool,
}

#[derive(Clone, Debug)]
pub struct StreamStart {
    pub conversion: YuvConversionSpec,
    pub audio_txs: Vec<Sender<Vec<f32>>>,
    pub mixed_feed_id: u64,
    pub stall_timeout: Duration,
    pub bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
}

/// High-level output boundary owned by the engine. The real implementation
/// encapsulates encoders, shared-encoder reuse, muxers and network sinks.
pub trait OutputBackend: Send {
    fn validate_stream_url(&self, profile: &Profile) -> Result<(), String>;
    fn bitrate_ladder_kbps(&self, profile: &Profile) -> Vec<u32>;
    fn stream_stall_timeout(&self, profile: &Profile) -> Duration;

    fn start_recording(
        &mut self,
        profile: &Profile,
        tracks: Vec<(String, String)>,
        clock: Arc<dyn Clock>,
    ) -> Result<RecordingStart, String>;
    fn stop_recording(&mut self) -> Result<Option<PathBuf>, String>;
    fn pause_recording(&mut self) -> Result<Option<PathBuf>, String>;
    fn resume_recording(
        &mut self,
        profile: &Profile,
        tracks: Vec<(String, String)>,
        clock: Arc<dyn Clock>,
    ) -> Result<Option<RecordingStart>, String>;
    fn recording_error(&self) -> Option<String>;
    fn recording_conversion(&self) -> Option<YuvConversionSpec>;

    fn start_stream(
        &mut self,
        profile: &Profile,
        stream_key: &str,
        clock: Arc<dyn Clock>,
    ) -> Result<StreamStart, String>;
    fn stop_stream(
        &mut self,
        profile: &Profile,
        keep_encoder_for_recording: bool,
        healthy: bool,
    ) -> Result<(), String>;
    fn stream_signals(
        &mut self,
        now: Instant,
        stall_timeout: Duration,
    ) -> Result<StreamSignals, String>;
    fn abort_stream_sink(&mut self);
    fn reconnect_stream(&mut self, profile: &Profile, key: &str) -> Result<StreamAudio, String>;
    fn change_stream_bitrate(
        &mut self,
        profile: &Profile,
        key: &str,
        bitrate_kbps: u32,
        respawn_sink: bool,
    ) -> Result<Option<StreamAudio>, String>;
    fn detach_shared_recording(&mut self) -> Result<Option<PathBuf>, String>;
    fn attach_shared_recording(
        &mut self,
        profile: &Profile,
        recording: &RecordingConfig,
        tracks: Vec<(String, String)>,
        clock: Arc<dyn Clock>,
    ) -> Result<RecordingStart, String>;

    fn send_video(&mut self, spec: &YuvConversionSpec, frame: Arc<VideoFrame>) -> bool;
}
