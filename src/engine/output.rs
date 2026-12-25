use crate::config::{
    recording_directory, ColorRange, ColorSpace, EncoderCodec, EncoderConfig, EncoderOutput,
    Profile, RecordingConfig,
};
use crate::engine::aac::AacEncoder;
use crate::engine::frame::VideoFrame;
use crate::engine::gl::{YuvConversionSpec, YuvFormat};
use crate::engine::mp4::{AudioTrackConfig, FragmentedMp4Writer};
use crate::engine::rtmp::{self, RtmpMediaSink, RtmpShared, RtmpTarget, StreamMetadata};
use crate::engine::video_encoder::{EncoderParams, VideoEncoder};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type SpawnOutput = (Child, Option<ChildStdin>, Vec<File>);
type VideoChannel = (SyncSender<Arc<VideoFrame>>, Receiver<Arc<VideoFrame>>);

#[derive(Clone, Debug)]
pub enum OutputKind {
    Recording { path: PathBuf },
}

pub struct OutputHandle {
    pub kind: OutputKind,
    pub paused: bool,
    pub started_at: Instant,
    pub paused_total: Duration,
    pub paused_since: Option<Instant>,
    pub video_tx: Option<SyncSender<Arc<VideoFrame>>>,
    pub audio_txs: Vec<Sender<Vec<f32>>>,
    pub paused_flag: Arc<AtomicBool>,
    pub fps: u32,
    pub conversion: YuvConversionSpec,
    pub frame_accumulator: f64,
    threads: Vec<JoinHandle<()>>,
    child: Child,
}

impl OutputHandle {
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn elapsed(&self) -> Duration {
        let now = Instant::now();
        let running = now.saturating_duration_since(self.started_at);
        let mut paused = self.paused_total;
        if let Some(since) = self.paused_since {
            paused += now.saturating_duration_since(since);
        }
        running.saturating_sub(paused)
    }

    pub fn pause(&mut self) {
        if !self.paused {
            self.paused = true;
            self.paused_since = Some(Instant::now());
            self.paused_flag.store(true, Ordering::SeqCst);
        }
    }

    pub fn resume(&mut self) {
        if self.paused {
            if let Some(since) = self.paused_since.take() {
                self.paused_total += Instant::now().saturating_duration_since(since);
            }
            self.paused = false;
            self.paused_flag.store(false, Ordering::SeqCst);
        }
    }

    pub fn should_emit_frame(&mut self, canvas_fps: u32) -> bool {
        if self.paused {
            return false;
        }
        let ratio = self.fps as f64 / canvas_fps.max(1) as f64;
        if ratio >= 0.999 {
            return true;
        }
        self.frame_accumulator += ratio;
        if self.frame_accumulator >= 0.999 {
            self.frame_accumulator -= 1.0;
            true
        } else {
            false
        }
    }

    pub fn send_video(&self, frame: Arc<VideoFrame>) {
        if let Some(tx) = &self.video_tx {
            let _ = tx.try_send(frame);
        }
    }

    pub fn stop(mut self) {
        self.video_tx.take();
        self.audio_txs.clear();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        // Give ffmpeg a moment to finalize the file.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    }
}

fn make_pipe() -> io::Result<(OwnedFd, File)> {
    let mut fds = [0i32; 2];
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { File::from_raw_fd(fds[1]) };
    Ok((read, write))
}

fn write_f32_block(file: &mut File, block: &[f32]) -> io::Result<()> {
    let bytes = unsafe { std::slice::from_raw_parts(block.as_ptr() as *const u8, block.len() * 4) };
    file.write_all(bytes)
}

fn spawn_ffmpeg(args: &[String], pipe_count: usize) -> Result<SpawnOutput, String> {
    let mut read_ends: Vec<OwnedFd> = Vec::new();
    let mut write_ends: Vec<File> = Vec::new();
    for _ in 0..pipe_count {
        let (r, w) = make_pipe().map_err(|e| format!("pipe failed: {e}"))?;
        read_ends.push(r);
        write_ends.push(w);
    }
    let raw_fds: Vec<RawFd> = read_ends.iter().map(|fd| fd.as_raw_fd()).collect();
    let mut cmd = Command::new("ffmpeg");
    cmd.args(args);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    unsafe {
        cmd.pre_exec(move || {
            let mut saved: Vec<RawFd> = Vec::with_capacity(raw_fds.len());
            for (i, fd) in raw_fds.iter().enumerate() {
                let high = libc::fcntl(*fd, libc::F_DUPFD, 100 + i as i32);
                if high < 0 {
                    return Err(io::Error::last_os_error());
                }
                saved.push(high);
            }
            for (i, fd) in saved.iter().enumerate() {
                let target = 3 + i as i32;
                if libc::dup2(*fd, target) < 0 {
                    return Err(io::Error::last_os_error());
                }
                libc::fcntl(target, libc::F_SETFD, 0);
            }
            for fd in saved {
                libc::close(fd);
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start ffmpeg: {e}"))?;
    drop(read_ends);
    let stdin = child.stdin.take();
    Ok((child, stdin, write_ends))
}

fn normalize_codec(codec: &str) -> &'static str {
    EncoderCodec::from_id(codec).ffmpeg_name()
}

fn yuv_format_for(codec: EncoderCodec) -> YuvFormat {
    if codec == EncoderCodec::LibX264 {
        YuvFormat::I420
    } else {
        YuvFormat::Nv12
    }
}

fn pixel_format_name(format: YuvFormat) -> &'static str {
    match format {
        YuvFormat::Nv12 => "nv12",
        YuvFormat::I420 => "yuv420p",
    }
}

fn append_color_metadata_args(
    args: &mut Vec<String>,
    color_space: ColorSpace,
    color_range: ColorRange,
) {
    let (space, primaries, trc) = match color_space {
        ColorSpace::Bt709 => ("bt709", "bt709", "bt709"),
        ColorSpace::Bt601 => ("smpte170m", "smpte170m", "smpte170m"),
    };
    let range = match color_range {
        ColorRange::Limited => "tv",
        ColorRange::Full => "pc",
    };
    args.extend([
        "-color_range".to_string(),
        range.to_string(),
        "-colorspace".to_string(),
        space.to_string(),
        "-color_primaries".to_string(),
        primaries.to_string(),
        "-color_trc".to_string(),
        trc.to_string(),
    ]);
}

struct CodecArgs<'a> {
    codec: &'a str,
    recording: bool,
    fps: u32,
    keyframe_seconds: u32,
    bitrate_kbps: u32,
    cq: u32,
    encoder: &'a EncoderConfig,
}

fn append_video_codec_args(args: &mut Vec<String>, spec: CodecArgs<'_>) {
    let gop = spec.fps.max(1) * spec.keyframe_seconds.max(1);
    let encoder_codec = EncoderCodec::from_id(spec.codec);
    let output = if spec.recording {
        EncoderOutput::Recording
    } else {
        EncoderOutput::Streaming
    };
    let resolved = spec.encoder.resolved(encoder_codec, output);

    args.extend([
        "-c:v".to_string(),
        encoder_codec.ffmpeg_name().to_string(),
        "-preset".to_string(),
        resolved.preset.arg().to_string(),
    ]);
    if let Some(tune) = resolved.tune.arg() {
        args.extend(["-tune".to_string(), tune.to_string()]);
    }
    if let Some(profile) = resolved.encoder_profile.arg() {
        args.extend(["-profile:v".to_string(), profile.to_string()]);
    }
    if spec.recording {
        match encoder_codec {
            EncoderCodec::LibX264 => {
                args.extend(["-crf".to_string(), spec.cq.to_string()]);
            }
            _ => {
                args.extend([
                    "-rc".to_string(),
                    "vbr".to_string(),
                    "-cq".to_string(),
                    spec.cq.to_string(),
                    "-b:v".to_string(),
                    "0".to_string(),
                ]);
            }
        }
    } else {
        let bitrate = format!("{}k", spec.bitrate_kbps);
        let maxrate = format!("{}k", spec.bitrate_kbps);
        let bufsize = format!("{}k", spec.bitrate_kbps * 2);
        match encoder_codec {
            EncoderCodec::LibX264 => {
                args.extend([
                    "-b:v".to_string(),
                    bitrate,
                    "-maxrate".to_string(),
                    maxrate,
                    "-bufsize".to_string(),
                    bufsize,
                ]);
            }
            _ => {
                args.extend([
                    "-rc".to_string(),
                    "cbr".to_string(),
                    "-b:v".to_string(),
                    bitrate,
                    "-maxrate".to_string(),
                    maxrate,
                    "-bufsize".to_string(),
                    bufsize,
                ]);
            }
        }
    }
    args.extend([
        "-g".to_string(),
        gop.to_string(),
        "-bf".to_string(),
        resolved.b_frames.to_string(),
    ]);
    match encoder_codec {
        EncoderCodec::LibX264 => {
            args.extend([
                "-rc-lookahead".to_string(),
                resolved.lookahead.to_string(),
                "-aq-mode".to_string(),
                resolved.aq.x264_mode().to_string(),
            ]);
        }
        _ => {
            args.extend([
                "-multipass".to_string(),
                resolved.multipass.arg().to_string(),
                "-rc-lookahead".to_string(),
                resolved.lookahead.to_string(),
            ]);
            let (spatial, temporal) = resolved.aq.nvenc_flags();
            if spatial {
                args.extend(["-spatial-aq".to_string(), "1".to_string()]);
            }
            if temporal {
                args.extend(["-temporal-aq".to_string(), "1".to_string()]);
            }
        }
    }
    append_color_metadata_args(args, resolved.color_space, resolved.color_range);
    if spec.recording && encoder_codec == EncoderCodec::HevcNvenc {
        args.extend(["-tag:v".to_string(), "hvc1".to_string()]);
    }
}

fn pad_to_four(n: u32) -> u32 {
    let r = n % 4;
    if r == 0 {
        n
    } else {
        n + (4 - r)
    }
}

/// Smallest output dimensions accepted by all supported encoders (including NVENC HEVC).
/// Configured values below these limits are treated as "use canvas".
pub const MIN_OUTPUT_WIDTH: u32 = 160;
pub const MIN_OUTPUT_HEIGHT: u32 = 90;

fn resolve_output_dimension(configured: u32, canvas: u32, minimum: u32) -> u32 {
    let value = if configured >= minimum {
        configured
    } else {
        canvas.max(minimum)
    };
    pad_to_four(value.max(minimum))
}

fn resolve_fps(configured: u32, canvas_fps: u32) -> u32 {
    if configured == 0 {
        canvas_fps.max(1)
    } else {
        configured
    }
}

#[derive(Clone, Debug)]
pub struct VideoSpec {
    pub out_w: u32,
    pub out_h: u32,
    pub fps: u32,
    pub codec: String,
    pub bitrate_kbps: u32,
    pub keyframe_seconds: u32,
    pub encoder: EncoderConfig,
}

impl VideoSpec {
    pub fn for_stream(profile: &Profile) -> Self {
        let stream = &profile.stream;
        let canvas = &profile.canvas;
        let in_w = canvas.width.max(2);
        let in_h = canvas.height.max(2);
        Self {
            out_w: resolve_output_dimension(stream.width, in_w, MIN_OUTPUT_WIDTH),
            out_h: resolve_output_dimension(stream.height, in_h, MIN_OUTPUT_HEIGHT),
            fps: resolve_fps(stream.fps, canvas.fps),
            codec: normalize_codec(&stream.codec).to_string(),
            bitrate_kbps: stream.bitrate_kbps,
            keyframe_seconds: stream.keyframe_seconds.max(1),
            encoder: stream.encoder.clone(),
        }
    }

    pub fn is_hevc(&self) -> bool {
        self.codec == "hevc_nvenc"
    }

    pub fn conversion(&self) -> YuvConversionSpec {
        let codec = EncoderCodec::from_id(&self.codec);
        let resolved = self.encoder.resolved(codec, EncoderOutput::Streaming);
        YuvConversionSpec {
            width: self.out_w,
            height: self.out_h,
            format: yuv_format_for(codec),
            color_space: resolved.color_space,
            color_range: resolved.color_range,
            scale_filter: resolved.scale_filter,
        }
    }
}

fn recording_video(profile: &Profile) -> (YuvConversionSpec, u32) {
    let rec = &profile.recording;
    let canvas = &profile.canvas;
    let in_w = canvas.width.max(2);
    let in_h = canvas.height.max(2);
    let out_w = resolve_output_dimension(rec.width, in_w, MIN_OUTPUT_WIDTH);
    let out_h = resolve_output_dimension(rec.height, in_h, MIN_OUTPUT_HEIGHT);
    let fps = resolve_fps(rec.fps, canvas.fps);
    let codec = EncoderCodec::from_id(&rec.codec);
    let resolved = rec.encoder.resolved(codec, EncoderOutput::Recording);
    (
        YuvConversionSpec {
            width: out_w,
            height: out_h,
            format: yuv_format_for(codec),
            color_space: resolved.color_space,
            color_range: resolved.color_range,
            scale_filter: resolved.scale_filter,
        },
        fps,
    )
}

pub fn validate_stream_url(profile: &Profile) -> Result<(), String> {
    rtmp::validate_url(&profile.stream.url)
}

const TS_CHUNK_QUEUE: usize = 64;
/// Lowest video bitrate the adaptive controller will use.
pub const ADAPTIVE_MIN_BITRATE_KBPS: u32 = 300;
/// Queue occupancy (half of the sink queue) that counts as upload pressure.
pub const ADAPTIVE_PRESSURE_QUEUE_DEPTH: usize = TS_CHUNK_QUEUE / 2;
/// A blocked video-pipe write of at least this long counts as upload pressure.
pub const ADAPTIVE_BLOCKED_WRITE_THRESHOLD: Duration = Duration::from_millis(500);

/// Builds the descending bitrate ladder for a Stream from its configured ceiling.
pub fn bitrate_ladder_kbps(configured: u32) -> Vec<u32> {
    let mut ladder = vec![configured];
    if configured <= ADAPTIVE_MIN_BITRATE_KBPS {
        return ladder;
    }
    for pct in [70u64, 50, 35, 25, 15, 10, 5] {
        let raw = (u64::from(configured) * pct / 100) as u32;
        let rounded = ((raw + 50) / 100) * 100;
        let value = rounded.max(ADAPTIVE_MIN_BITRATE_KBPS);
        if value < *ladder.last().unwrap() {
            ladder.push(value);
        }
    }
    ladder
}

struct VideoChunk {
    payload: Arc<Vec<u8>>,
    timestamp: u32,
    keyframe: bool,
    sequence_header: bool,
}

struct SinkMetrics {
    queued: AtomicUsize,
    dropped: AtomicU64,
    blocked_since: Mutex<Option<Instant>>,
}

impl SinkMetrics {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queued: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
            blocked_since: Mutex::new(None),
        })
    }
}

struct SinkEntry {
    tx: SyncSender<Arc<VideoChunk>>,
    resync: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
    metrics: Arc<SinkMetrics>,
    awaiting_keyframe: bool,
}

struct VideoSinkClient {
    tx: SyncSender<Arc<VideoChunk>>,
    resync: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
    metrics: Arc<SinkMetrics>,
}

struct VideoSinkReceiver {
    rx: Receiver<Arc<VideoChunk>>,
    resync: Arc<AtomicBool>,
    metrics: Arc<SinkMetrics>,
}

fn spawn_video_channel() -> (VideoSinkClient, VideoSinkReceiver) {
    let (tx, rx) = sync_channel::<Arc<VideoChunk>>(TS_CHUNK_QUEUE);
    let resync = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(AtomicU64::new(0));
    let metrics = SinkMetrics::new();
    (
        VideoSinkClient {
            tx,
            resync: resync.clone(),
            started,
            progress,
            metrics: metrics.clone(),
        },
        VideoSinkReceiver {
            rx,
            resync,
            metrics,
        },
    )
}

struct Fanout {
    sinks: HashMap<u64, SinkEntry>,
    sequence_header: Option<Arc<VideoChunk>>,
}

fn send_chunk(fanout: &Arc<Mutex<Fanout>>, chunk: &Arc<VideoChunk>) {
    let mut fanout = fanout.lock().unwrap();
    if chunk.sequence_header {
        fanout.sequence_header = Some(chunk.clone());
    }
    let mut removed = Vec::new();
    for (id, sink) in fanout.sinks.iter_mut() {
        if sink.awaiting_keyframe && !chunk.keyframe && !chunk.sequence_header {
            continue;
        }
        sink.metrics.queued.fetch_add(1, Ordering::Relaxed);
        match sink.tx.try_send(chunk.clone()) {
            Ok(()) => {
                sink.progress.fetch_add(1, Ordering::Relaxed);
                if chunk.keyframe {
                    sink.awaiting_keyframe = false;
                    sink.started.store(true, Ordering::Relaxed);
                }
            }
            Err(TrySendError::Full(_)) => {
                sink.metrics.queued.fetch_sub(1, Ordering::Relaxed);
                sink.metrics.dropped.fetch_add(1, Ordering::Relaxed);
                sink.awaiting_keyframe = true;
                sink.resync.store(true, Ordering::SeqCst);
            }
            Err(TrySendError::Disconnected(_)) => {
                sink.metrics.queued.fetch_sub(1, Ordering::Relaxed);
                removed.push(*id);
            }
        }
    }
    for id in removed {
        fanout.sinks.remove(&id);
    }
}

pub struct SharedVideoEncoder {
    spec: VideoSpec,
    video_tx: Option<SyncSender<Arc<VideoFrame>>>,
    frame_accumulator: f64,
    sinks: Arc<Mutex<Fanout>>,
    encoder_thread: Option<JoinHandle<()>>,
}

impl SharedVideoEncoder {
    pub fn new(spec: VideoSpec) -> Result<Self, String> {
        let codec = EncoderCodec::from_id(&spec.codec);
        let resolved = spec.encoder.resolved(codec, EncoderOutput::Streaming);
        let params = EncoderParams {
            codec,
            width: spec.out_w,
            height: spec.out_h,
            fps: spec.fps,
            bitrate_kbps: spec.bitrate_kbps,
            keyframe_seconds: spec.keyframe_seconds,
            resolved,
        };
        let sinks = Arc::new(Mutex::new(Fanout {
            sinks: HashMap::new(),
            sequence_header: None,
        }));
        let (video_tx, video_rx) = sync_channel::<Arc<VideoFrame>>(2);
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let thread_sinks = sinks.clone();
        let encoder_thread = thread::Builder::new()
            .name("camerino-video-encoder".into())
            .spawn(move || {
                let mut encoder = match VideoEncoder::new(&params) {
                    Ok(encoder) => encoder,
                    Err(reason) => {
                        let _ = init_tx.send(Err(reason));
                        return;
                    }
                };
                let sequence_header = Arc::new(VideoChunk {
                    payload: Arc::new(encoder.sequence_header_payload().to_vec()),
                    timestamp: 0,
                    keyframe: false,
                    sequence_header: true,
                });
                send_chunk(&thread_sinks, &sequence_header);
                if init_tx.send(Ok(())).is_err() {
                    thread_sinks.lock().unwrap().sinks.clear();
                    return;
                }
                let rx = video_rx;
                let mut frame_index = 0u64;
                while let Ok(frame) = rx.recv() {
                    match encoder.encode_frame(frame.data(), frame_index) {
                        Ok(frames) => {
                            frame_index += 1;
                            for encoded in frames {
                                let chunk = Arc::new(VideoChunk {
                                    payload: Arc::new(encoded.payload),
                                    timestamp: encoded.timestamp_ms,
                                    keyframe: encoded.keyframe,
                                    sequence_header: false,
                                });
                                send_chunk(&thread_sinks, &chunk);
                            }
                        }
                        Err(reason) => {
                            eprintln!("camerino: video encoder error: {reason}");
                            break;
                        }
                    }
                }
                match encoder.flush() {
                    Ok(frames) => {
                        for encoded in frames {
                            let chunk = Arc::new(VideoChunk {
                                payload: Arc::new(encoded.payload),
                                timestamp: encoded.timestamp_ms,
                                keyframe: encoded.keyframe,
                                sequence_header: false,
                            });
                            send_chunk(&thread_sinks, &chunk);
                        }
                    }
                    Err(reason) => eprintln!("camerino: video encoder flush error: {reason}"),
                }
                thread_sinks.lock().unwrap().sinks.clear();
            })
            .map_err(|e| format!("thread spawn failed: {e}"))?;
        match init_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => {
                let _ = encoder_thread.join();
                return Err(reason);
            }
            Err(_) => {
                let _ = encoder_thread.join();
                return Err("video encoder thread exited during initialization".to_string());
            }
        }
        Ok(Self {
            spec,
            video_tx: Some(video_tx),
            frame_accumulator: 0.0,
            sinks,
            encoder_thread: Some(encoder_thread),
        })
    }

    pub fn spec(&self) -> &VideoSpec {
        &self.spec
    }

    pub fn should_emit_frame(&mut self, canvas_fps: u32) -> bool {
        let ratio = self.spec.fps as f64 / canvas_fps.max(1) as f64;
        if ratio >= 0.999 {
            return true;
        }
        self.frame_accumulator += ratio;
        if self.frame_accumulator >= 0.999 {
            self.frame_accumulator -= 1.0;
            true
        } else {
            false
        }
    }

    pub fn send_video(&self, frame: Arc<VideoFrame>) {
        if let Some(tx) = &self.video_tx {
            let _ = tx.try_send(frame);
        }
    }

    fn attach_sink(&self, id: u64, client: VideoSinkClient) {
        let mut fanout = self.sinks.lock().unwrap();
        let entry = SinkEntry {
            tx: client.tx,
            resync: client.resync,
            started: client.started,
            progress: client.progress,
            metrics: client.metrics,
            awaiting_keyframe: true,
        };
        if let Some(sequence_header) = fanout.sequence_header.clone() {
            entry.metrics.queued.fetch_add(1, Ordering::Relaxed);
            if entry.tx.try_send(sequence_header).is_err() {
                entry.metrics.queued.fetch_sub(1, Ordering::Relaxed);
            }
        }
        fanout.sinks.insert(id, entry);
    }

    fn detach_sink(&self, id: u64) {
        self.sinks.lock().unwrap().sinks.remove(&id);
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    pub fn finish(&mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.video_tx.take();
        if let Some(handle) = self.encoder_thread.take() {
            let _ = handle.join();
        }
        self.sinks.lock().unwrap().sinks.clear();
    }
}

impl Drop for SharedVideoEncoder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Minimum time without progress in the video pipe before a Stream sink is
/// considered stalled and reconnected.
const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Timeout used to detect a stalled or hung Stream sink. It is at least
/// `STREAM_STALL_TIMEOUT` and long enough to cover one keyframe interval while
/// a replacement sink waits for its first keyframe.
pub fn stream_stall_timeout(profile: &Profile) -> Duration {
    let keyframe_wait = Duration::from_secs(profile.stream.keyframe_seconds.max(1) as u64 + 5);
    STREAM_STALL_TIMEOUT.max(keyframe_wait)
}

struct SinkProgress {
    progress: Arc<AtomicU64>,
    last_value: u64,
    last_change: Instant,
}

impl SinkProgress {
    fn new(progress: Arc<AtomicU64>, now: Instant) -> Self {
        let last_value = progress.load(Ordering::Relaxed);
        Self {
            progress,
            last_value,
            last_change: now,
        }
    }

    fn stalled(&mut self, now: Instant, timeout: Duration) -> bool {
        let value = self.progress.load(Ordering::Relaxed);
        if value != self.last_value {
            self.last_value = value;
            self.last_change = now;
            return false;
        }
        now.saturating_duration_since(self.last_change) >= timeout
    }
}

pub struct StreamSinkHandle {
    sink_id: u64,
    pub audio_txs: Vec<Sender<Vec<f32>>>,
    started: Arc<AtomicBool>,
    progress: SinkProgress,
    metrics: Arc<SinkMetrics>,
    rtmp: RtmpMediaSink,
    threads: Vec<JoinHandle<()>>,
}

impl StreamSinkHandle {
    /// True once the sink has accepted its first video keyframe.
    pub fn has_started(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }

    /// True once at least one encoded chunk was dropped because the sink queue filled.
    pub fn has_dropped_chunks(&self) -> bool {
        self.metrics.dropped.load(Ordering::Relaxed) > 0
    }

    /// Early upload congestion signal from the sink input queue or a blocked write.
    pub fn under_pressure(&self, now: Instant) -> bool {
        if self.metrics.queued.load(Ordering::Relaxed) >= ADAPTIVE_PRESSURE_QUEUE_DEPTH {
            return true;
        }
        let blocked_since = *self.metrics.blocked_since.lock().unwrap();
        blocked_since.is_some_and(|since| {
            now.saturating_duration_since(since) >= ADAPTIVE_BLOCKED_WRITE_THRESHOLD
        })
    }

    /// Returns an error when the RTMP connection failed or the video pipe
    /// stalled for longer than `stall_timeout`.
    pub fn check_health(&mut self, now: Instant, stall_timeout: Duration) -> Result<(), String> {
        if let Some(reason) = self.rtmp.error() {
            return Err(reason);
        }
        if self.progress.stalled(now, stall_timeout) {
            return Err(format!(
                "no video written to stream sink for {}s",
                stall_timeout.as_secs()
            ));
        }
        Ok(())
    }

    pub fn stop(mut self, encoder: &SharedVideoEncoder) {
        self.stop_impl(encoder);
    }

    /// Stops a failed or stalled sink.
    pub fn abort(mut self, encoder: &SharedVideoEncoder) {
        self.stop_impl(encoder);
    }

    fn stop_impl(&mut self, encoder: &SharedVideoEncoder) {
        self.rtmp.shutdown();
        encoder.detach_sink(self.sink_id);
        self.audio_txs.clear();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        self.rtmp.join();
    }
}

pub fn spawn_stream_sink(
    profile: &Profile,
    stream_key: &str,
    encoder: &SharedVideoEncoder,
    sink_id: u64,
) -> Result<StreamSinkHandle, String> {
    spawn_stream_sink_inner(profile, stream_key, encoder, sink_id, None)
}

#[cfg(test)]
fn spawn_stream_sink_with_database(
    profile: &Profile,
    stream_key: &str,
    encoder: &SharedVideoEncoder,
    sink_id: u64,
    database: &gio::TlsDatabase,
) -> Result<StreamSinkHandle, String> {
    spawn_stream_sink_inner(profile, stream_key, encoder, sink_id, Some(database))
}

fn spawn_stream_sink_inner(
    profile: &Profile,
    stream_key: &str,
    encoder: &SharedVideoEncoder,
    sink_id: u64,
    tls_database: Option<&gio::TlsDatabase>,
) -> Result<StreamSinkHandle, String> {
    let stream = &profile.stream;
    let target: RtmpTarget = rtmp::parse_target(&profile.stream.url, stream_key)?;
    let spec = encoder.spec();
    let metadata = StreamMetadata {
        width: spec.out_w,
        height: spec.out_h,
        fps: spec.fps,
        video_bitrate_kbps: spec.bitrate_kbps,
        audio_bitrate_kbps: stream.audio_bitrate_kbps,
        is_hevc: spec.is_hevc(),
    };
    let metadata_payload = rtmp::metadata_payload(&metadata)?;
    let aac = AacEncoder::new(stream.audio_bitrate_kbps)?;
    let aac_config = aac.config().to_vec();
    let aac_frame_length = aac.frame_length() as u64;
    let shared = Arc::new(RtmpShared::new(stream_key.trim().to_string()));
    let rtmp = rtmp::spawn_media_sink(target, metadata_payload, shared, tls_database.cloned())
        .map_err(|e| format!("thread spawn failed: {e}"))?;
    let sender = rtmp.sender();
    let (client, receiver) = spawn_video_channel();
    let started = client.started.clone();
    let progress = SinkProgress::new(client.progress.clone(), Instant::now());
    let metrics = client.metrics.clone();
    encoder.attach_sink(sink_id, client);

    let mut threads = Vec::new();
    let video_sender = sender.clone();
    let video_metrics = metrics.clone();
    let video_resync = receiver.resync;
    let video_rx = receiver.rx;
    threads.push(
        thread::Builder::new()
            .name("camerino-stream-video".into())
            .spawn(move || {
                let rx = video_rx;
                let mut base_timestamp: Option<u32> = None;
                while let Ok(chunk) = rx.recv() {
                    video_metrics.queued.fetch_sub(1, Ordering::Relaxed);
                    if video_resync.load(Ordering::SeqCst) {
                        if !chunk.keyframe {
                            continue;
                        }
                        video_resync.store(false, Ordering::SeqCst);
                    }
                    let timestamp = if chunk.sequence_header {
                        0
                    } else {
                        let base = *base_timestamp.get_or_insert(chunk.timestamp);
                        chunk.timestamp.saturating_sub(base)
                    };
                    *video_metrics.blocked_since.lock().unwrap() = Some(Instant::now());
                    let result = video_sender.send_video(timestamp, &chunk.payload);
                    *video_metrics.blocked_since.lock().unwrap() = None;
                    if result.is_err() {
                        break;
                    }
                }
                if !video_sender.is_stopped() {
                    video_sender.fail("video encoder stream ended");
                }
            })
            .map_err(|e| format!("thread spawn failed: {e}"))?,
    );

    let (audio_tx, audio_rx) = std::sync::mpsc::channel::<Vec<f32>>();
    let audio_sender = sender;
    let audio_gate = started.clone();
    threads.push(
        thread::Builder::new()
            .name("camerino-stream-audio".into())
            .spawn(move || {
                let rx = audio_rx;
                let mut encoder = aac;
                let mut sequence_sent = false;
                let mut frame_index: u64 = 0;
                while let Ok(block) = rx.recv() {
                    if !audio_gate.load(Ordering::Relaxed) {
                        continue;
                    }
                    if !sequence_sent {
                        let mut payload = Vec::with_capacity(2 + aac_config.len());
                        payload.push(0xaf);
                        payload.push(0x00);
                        payload.extend_from_slice(&aac_config);
                        if audio_sender.send_audio(0, &payload).is_err() {
                            break;
                        }
                        sequence_sent = true;
                    }
                    match encoder.encode(&block) {
                        Ok(frames) => {
                            let mut failed = false;
                            for frame in frames {
                                let timestamp =
                                    (u128::from(frame_index) * u128::from(aac_frame_length) * 1000
                                        / 48_000) as u32;
                                let mut payload = Vec::with_capacity(2 + frame.len());
                                payload.push(0xaf);
                                payload.push(0x01);
                                payload.extend_from_slice(&frame);
                                if audio_sender.send_audio(timestamp, &payload).is_err() {
                                    failed = true;
                                    break;
                                }
                                frame_index += 1;
                            }
                            if failed {
                                break;
                            }
                        }
                        Err(reason) => {
                            audio_sender.fail(&format!("AAC encoding failed: {reason}"));
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("thread spawn failed: {e}"))?,
    );

    Ok(StreamSinkHandle {
        sink_id,
        audio_txs: vec![audio_tx],
        started,
        progress,
        metrics,
        rtmp,
        threads,
    })
}

enum MuxEvent {
    Video(Arc<VideoChunk>),
    Audio { track: usize, data: Vec<u8> },
}

fn record_sink_error(error: &Arc<Mutex<Option<String>>>, reason: String) {
    let mut slot = error.lock().unwrap();
    if slot.is_none() {
        *slot = Some(reason);
    }
}

pub struct SharedRecordingSink {
    pub path: PathBuf,
    pub audio_txs: Vec<Sender<Vec<f32>>>,
    sink_id: u64,
    threads: Vec<JoinHandle<()>>,
    mux_thread: Option<JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
}

impl SharedRecordingSink {
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }

    pub fn stop(mut self, encoder: &SharedVideoEncoder) {
        encoder.detach_sink(self.sink_id);
        self.audio_txs.clear();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        if let Some(handle) = self.mux_thread.take() {
            let _ = handle.join();
        }
    }
}

pub fn start_shared_recording_sink(
    rec: &RecordingConfig,
    track_channels: Vec<(String, String)>,
    encoder: &SharedVideoEncoder,
    sink_id: u64,
) -> Result<SharedRecordingSink, String> {
    let dir = recording_directory(rec);
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let path = unique_recording_path(&dir, rec);
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    let tracks: Vec<(String, String)> = if rec.separate_audio_tracks {
        track_channels
    } else {
        Vec::new()
    };
    let audio_inputs = 1 + tracks.len();
    let mut encoders = Vec::with_capacity(audio_inputs);
    let mut audio_configs = Vec::with_capacity(audio_inputs);
    let bitrate_bps = rec.audio_bitrate_kbps.saturating_mul(1000);
    for index in 0..audio_inputs {
        let aac = AacEncoder::new(rec.audio_bitrate_kbps)
            .map_err(|e| format!("Recording audio track {index}: {e}"))?;
        let title = if index == 0 {
            None
        } else {
            tracks.get(index - 1).map(|(_, name)| name.clone())
        };
        audio_configs.push(AudioTrackConfig {
            sample_rate: crate::engine::aac::SAMPLE_RATE,
            channels: crate::engine::aac::CHANNELS as u16,
            frame_length: aac.frame_length() as u32,
            bitrate_bps,
            config: aac.config().to_vec(),
            title,
        });
        encoders.push(aac);
    }
    let spec = encoder.spec();
    let writer =
        FragmentedMp4Writer::create(&path, spec.out_w, spec.out_h, spec.fps, audio_configs)?;

    let (mux_tx, mux_rx) = sync_channel::<MuxEvent>(256);
    let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let (client, receiver) = spawn_video_channel();
    let gate = client.started.clone();
    encoder.attach_sink(sink_id, client);
    let audio_ready = Arc::new(AtomicBool::new(false));

    let mut threads = Vec::new();
    let video_audio_ready = audio_ready.clone();
    let video_metrics = receiver.metrics.clone();
    let video_resync = receiver.resync;
    let video_rx = receiver.rx;
    let video_mux = mux_tx.clone();
    threads.push(
        thread::Builder::new()
            .name("camerino-shared-rec-video".into())
            .spawn(move || {
                let rx = video_rx;
                while let Ok(chunk) = rx.recv() {
                    video_metrics.queued.fetch_sub(1, Ordering::Relaxed);
                    if video_resync.load(Ordering::SeqCst) {
                        if !chunk.keyframe {
                            continue;
                        }
                        video_resync.store(false, Ordering::SeqCst);
                    }
                    let is_sequence_header = chunk.sequence_header;
                    if video_mux.send(MuxEvent::Video(chunk)).is_err() {
                        break;
                    }
                    if is_sequence_header {
                        video_audio_ready.store(true, Ordering::SeqCst);
                    }
                }
            })
            .map_err(|e| format!("thread spawn failed: {e}"))?,
    );

    let mut audio_txs = Vec::with_capacity(audio_inputs);
    for (track_index, aac) in encoders.into_iter().enumerate() {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        audio_txs.push(tx);
        let gate = gate.clone();
        let audio_ready = audio_ready.clone();
        let mux_tx = mux_tx.clone();
        let error = error.clone();
        threads.push(
            thread::Builder::new()
                .name(format!("camerino-shared-rec-audio-{track_index}"))
                .spawn(move || {
                    let rx = rx;
                    let mut encoder = aac;
                    while let Ok(block) = rx.recv() {
                        if !gate.load(Ordering::Relaxed) || !audio_ready.load(Ordering::Relaxed) {
                            continue;
                        }
                        match encoder.encode(&block) {
                            Ok(frames) => {
                                let mut failed = false;
                                for frame in frames {
                                    if mux_tx
                                        .send(MuxEvent::Audio {
                                            track: track_index,
                                            data: frame,
                                        })
                                        .is_err()
                                    {
                                        failed = true;
                                        break;
                                    }
                                }
                                if failed {
                                    break;
                                }
                            }
                            Err(reason) => {
                                record_sink_error(
                                    &error,
                                    format!("AAC encoding failed on track {track_index}: {reason}"),
                                );
                                break;
                            }
                        }
                    }
                })
                .map_err(|e| format!("thread spawn failed: {e}"))?,
        );
    }
    drop(mux_tx);

    let mux_error = error.clone();
    let mux_thread = thread::Builder::new()
        .name("camerino-shared-rec-muxer".into())
        .spawn(move || {
            let mut writer = writer;
            let mut failed = false;
            loop {
                match mux_rx.recv() {
                    Ok(MuxEvent::Video(chunk)) => {
                        if let Err(reason) = writer.push_video_flv(chunk.timestamp, &chunk.payload)
                        {
                            record_sink_error(&mux_error, reason);
                            failed = true;
                            break;
                        }
                    }
                    Ok(MuxEvent::Audio { track, data }) => {
                        if let Err(reason) = writer.push_audio(track, &data) {
                            record_sink_error(&mux_error, reason);
                            failed = true;
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            if !failed {
                if let Err(reason) = writer.finish() {
                    record_sink_error(&mux_error, reason);
                }
            }
        })
        .map_err(|e| format!("thread spawn failed: {e}"))?;

    Ok(SharedRecordingSink {
        path,
        audio_txs,
        sink_id,
        threads,
        mux_thread: Some(mux_thread),
        error,
    })
}

pub fn start_recording(
    profile: &Profile,
    track_channels: Vec<(String, String)>, // (id, name) for optional separate tracks
) -> Result<OutputHandle, String> {
    let rec = &profile.recording;
    let (conversion, fps) = recording_video(profile);
    let out_w = conversion.width;
    let out_h = conversion.height;

    let dir = recording_directory(rec);
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let path = unique_recording_path(&dir, rec);
    if path.exists() {
        let _ = fs::remove_file(&path);
    }

    let tracks: Vec<(String, String)> = if rec.separate_audio_tracks {
        track_channels
    } else {
        Vec::new()
    };
    let audio_inputs = 1 + tracks.len();

    let encoder_codec = EncoderCodec::from_id(&rec.codec);
    let resolved = rec
        .encoder
        .resolved(encoder_codec, EncoderOutput::Recording);
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pixel_format".into(),
        pixel_format_name(conversion.format).into(),
        "-video_size".into(),
        format!("{out_w}x{out_h}"),
        "-framerate".into(),
        fps.to_string(),
    ];
    append_color_metadata_args(&mut args, resolved.color_space, resolved.color_range);
    args.extend(["-i".into(), "pipe:0".into()]);
    for i in 0..audio_inputs {
        args.extend([
            "-f".into(),
            "f32le".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            "-i".into(),
            format!("pipe:{}", 3 + i),
        ]);
    }
    args.extend(["-map".into(), "0:v:0".into()]);
    append_video_codec_args(
        &mut args,
        CodecArgs {
            codec: &rec.codec,
            recording: true,
            fps,
            keyframe_seconds: 2,
            bitrate_kbps: rec.audio_bitrate_kbps,
            cq: rec.cq,
            encoder: &rec.encoder,
        },
    );
    // Map mixed audio and optional separate tracks.
    args.extend([
        "-map".into(),
        "1:a:0".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{}k", rec.audio_bitrate_kbps),
        "-ar".into(),
        "48000".into(),
        "-ac".into(),
        "2".into(),
    ]);
    for (i, (_, name)) in tracks.iter().enumerate() {
        let input_idx = 2 + i;
        args.extend([
            "-map".into(),
            format!("{input_idx}:a:0"),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            format!("{}k", rec.audio_bitrate_kbps),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            format!("-metadata:s:a:{}", i + 1),
            format!("title={name}"),
        ]);
    }
    args.extend([
        "-movflags".into(),
        "+frag_keyframe+empty_moov+default_base_moof".into(),
        "-flush_packets".into(),
        "1".into(),
        "-f".into(),
        "mp4".into(),
        "-y".into(),
        path.to_string_lossy().into_owned(),
    ]);

    let (mut child, stdin, write_ends) = spawn_ffmpeg(&args, audio_inputs)?;
    let paused_flag = Arc::new(AtomicBool::new(false));
    let (video_tx, video_rx): VideoChannel = sync_channel(2);
    let mut threads = Vec::new();
    if let Some(mut stdin) = stdin {
        threads.push(
            thread::Builder::new()
                .name("camerino-rec-video".into())
                .spawn(move || {
                    while let Ok(frame) = video_rx.recv() {
                        if stdin.write_all(frame.data()).is_err() {
                            break;
                        }
                    }
                    let _ = stdin.flush();
                })
                .map_err(|e| format!("thread spawn failed: {e}"))?,
        );
    }
    let mut audio_txs = Vec::new();
    for (idx, mut file) in write_ends.into_iter().enumerate() {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        audio_txs.push(tx);
        let paused = paused_flag.clone();
        threads.push(
            thread::Builder::new()
                .name(format!("camerino-rec-audio-{idx}"))
                .spawn(move || {
                    while let Ok(block) = rx.recv() {
                        if paused.load(Ordering::Relaxed) {
                            continue;
                        }
                        if write_f32_block(&mut file, &block).is_err() {
                            break;
                        }
                    }
                })
                .map_err(|e| format!("thread spawn failed: {e}"))?,
        );
    }
    if let Ok(Some(status)) = child.try_wait() {
        return Err(format!("ffmpeg exited immediately with status {status}"));
    }
    Ok(OutputHandle {
        kind: OutputKind::Recording { path },
        paused: false,
        started_at: Instant::now(),
        paused_total: Duration::ZERO,
        paused_since: None,
        video_tx: Some(video_tx),
        audio_txs,
        paused_flag,
        fps,
        conversion,
        frame_accumulator: 0.0,
        threads,
        child,
    })
}

pub fn unique_recording_path(dir: &Path, rec: &RecordingConfig) -> PathBuf {
    let pattern = if rec.filename_pattern.trim().is_empty() {
        "camerino-%Y-%m-%d_%H-%M-%S.mp4"
    } else {
        rec.filename_pattern.trim()
    };
    let stamp = glib::DateTime::now_local()
        .ok()
        .and_then(|dt| dt.format(pattern).ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "camerino-recording.mp4".to_string());
    let mut name = stamp;
    if !name.ends_with(".mp4") {
        name.push_str(".mp4");
    }
    let candidate = dir.join(&name);
    if !candidate.exists() {
        return candidate;
    }
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("camerino");
    for i in 1..1000 {
        let p = dir.join(format!("{stem}-{i}.mp4"));
        if !p.exists() {
            return p;
        }
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        EncoderAq, EncoderMultipass, EncoderPreset, EncoderProfile, EncoderTune, ScaleFilter,
    };
    use crate::engine::rtmp::test_server::{ca_cert_path, ConnRecord, FakeRtmpServer, ServerMode};
    use gio::prelude::*;

    fn stream_test_profile(url: String) -> Profile {
        let mut profile = Profile::default();
        profile.canvas.width = 320;
        profile.canvas.height = 180;
        profile.canvas.fps = 20;
        profile.stream.url = url;
        profile.stream.codec = "libx264".to_string();
        profile.stream.bitrate_kbps = 500;
        profile.stream.keyframe_seconds = 1;
        profile
    }

    fn wait_for(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        condition()
    }

    fn append_flv_tag(out: &mut Vec<u8>, tag_type: u8, timestamp: u32, data: &[u8]) {
        out.push(tag_type);
        let size = data.len() as u32;
        out.push(((size >> 16) & 0xff) as u8);
        out.push(((size >> 8) & 0xff) as u8);
        out.push((size & 0xff) as u8);
        out.push(((timestamp >> 16) & 0xff) as u8);
        out.push(((timestamp >> 8) & 0xff) as u8);
        out.push((timestamp & 0xff) as u8);
        out.push(((timestamp >> 24) & 0xff) as u8);
        out.extend_from_slice(&[0u8, 0, 0]);
        out.extend_from_slice(data);
        out.extend_from_slice(&(11 + size).to_be_bytes());
    }

    fn top_level_boxes(data: &[u8]) -> Vec<(String, usize, usize)> {
        let mut boxes = Vec::new();
        let mut pos = 0usize;
        while pos + 8 <= data.len() {
            let size = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                as usize;
            if size < 8 || pos + size > data.len() {
                break;
            }
            let kind = String::from_utf8_lossy(&data[pos + 4..pos + 8]).into_owned();
            boxes.push((kind, pos, size));
            pos += size;
        }
        boxes
    }

    fn build_flv_from_record(record: &ConnRecord) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"FLV");
        out.push(1);
        out.push(0x05);
        out.extend_from_slice(&9u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        for payload in &record.script {
            let prefix = [
                0x02, 0x00, 0x0d, b'@', b's', b'e', b't', b'D', b'a', b't', b'a', b'F', b'r', b'a',
                b'm', b'e',
            ];
            let data = if payload.starts_with(&prefix) {
                &payload[prefix.len()..]
            } else {
                &payload[..]
            };
            append_flv_tag(&mut out, 18, 0, data);
        }
        for (timestamp, data) in &record.audio {
            append_flv_tag(&mut out, 8, *timestamp, data);
        }
        for (timestamp, data) in &record.video {
            append_flv_tag(&mut out, 9, *timestamp, data);
        }
        out
    }

    fn arg_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|index| args.get(index + 1))
            .map(String::as_str)
    }

    fn encode_args(codec: &str, recording: bool, cq: u32, encoder: &EncoderConfig) -> Vec<String> {
        let mut args = Vec::new();
        append_video_codec_args(
            &mut args,
            CodecArgs {
                codec,
                recording,
                fps: 30,
                keyframe_seconds: 2,
                bitrate_kbps: 6000,
                cq,
                encoder,
            },
        );
        args
    }

    #[test]
    fn bitrate_ladder_scales_from_configured_ceiling() {
        assert_eq!(
            bitrate_ladder_kbps(6000),
            vec![6000, 4200, 3000, 2100, 1500, 900, 600, 300]
        );
        assert_eq!(bitrate_ladder_kbps(500), vec![500, 400, 300]);
        assert_eq!(bitrate_ladder_kbps(300), vec![300]);
        assert_eq!(bitrate_ladder_kbps(200), vec![200]);
    }

    #[test]
    fn encoder_args_preserve_codec_defaults() {
        let default = EncoderConfig::default();
        let h264_recording = encode_args("h264_nvenc", true, 20, &default);
        assert_eq!(arg_value(&h264_recording, "-c:v"), Some("h264_nvenc"));
        assert_eq!(arg_value(&h264_recording, "-preset"), Some("p4"));
        assert_eq!(arg_value(&h264_recording, "-tune"), Some("hq"));
        assert_eq!(arg_value(&h264_recording, "-rc"), Some("vbr"));
        assert_eq!(arg_value(&h264_recording, "-cq"), Some("20"));
        assert_eq!(arg_value(&h264_recording, "-bf"), Some("3"));
        assert_eq!(arg_value(&h264_recording, "-multipass"), Some("disabled"));
        assert_eq!(arg_value(&h264_recording, "-rc-lookahead"), Some("0"));
        assert_eq!(arg_value(&h264_recording, "-profile:v"), None);
        assert!(!h264_recording.iter().any(|a| a == "-spatial-aq"));
        assert!(!h264_recording.iter().any(|a| a == "-temporal-aq"));

        let hevc_recording = encode_args("hevc_nvenc", true, 20, &default);
        assert_eq!(arg_value(&hevc_recording, "-c:v"), Some("hevc_nvenc"));
        assert_eq!(arg_value(&hevc_recording, "-tune"), Some("hq"));
        assert_eq!(arg_value(&hevc_recording, "-bf"), Some("0"));
        assert_eq!(arg_value(&hevc_recording, "-tag:v"), Some("hvc1"));

        let hevc_streaming = encode_args("hevc_nvenc", false, 0, &default);
        assert_eq!(arg_value(&hevc_streaming, "-rc"), Some("cbr"));
        assert_eq!(arg_value(&hevc_streaming, "-tag:v"), None);

        let x264_streaming = encode_args("libx264", false, 0, &default);
        assert_eq!(arg_value(&x264_streaming, "-c:v"), Some("libx264"));
        assert_eq!(arg_value(&x264_streaming, "-preset"), Some("veryfast"));
        assert_eq!(arg_value(&x264_streaming, "-tune"), Some("zerolatency"));
        assert_eq!(arg_value(&x264_streaming, "-bf"), Some("3"));
        assert_eq!(arg_value(&x264_streaming, "-rc-lookahead"), Some("-1"));
        assert_eq!(arg_value(&x264_streaming, "-aq-mode"), Some("1"));
        assert!(!x264_streaming.iter().any(|a| a == "-multipass"));
    }

    #[test]
    fn video_spec_feeds_yuv_at_output_resolution_with_color_metadata() {
        let mut profile = Profile::default();
        profile.canvas.width = 1920;
        profile.canvas.height = 1080;
        profile.stream.codec = "h264_nvenc".to_string();
        profile.stream.width = 1280;
        profile.stream.height = 720;
        profile.stream.fps = 30;
        let spec = VideoSpec::for_stream(&profile);
        assert_eq!(spec.conversion().format, YuvFormat::Nv12);
        assert_eq!(spec.conversion().width, 1280);
        assert_eq!(spec.conversion().height, 720);
        assert_eq!(spec.conversion().color_space, ColorSpace::Bt709);
        assert_eq!(spec.conversion().color_range, ColorRange::Limited);

        profile.stream.codec = "libx264".to_string();
        profile.stream.encoder.color_space = Some(ColorSpace::Bt601);
        profile.stream.encoder.color_range = Some(ColorRange::Full);
        profile.stream.encoder.scale_filter = Some(ScaleFilter::Area);
        let spec = VideoSpec::for_stream(&profile);
        let spec_conversion = spec.conversion();
        assert_eq!(spec_conversion.format, YuvFormat::I420);
        assert_eq!(spec_conversion.color_space, ColorSpace::Bt601);
        assert_eq!(spec_conversion.color_range, ColorRange::Full);
        assert_eq!(spec_conversion.scale_filter, ScaleFilter::Area);

        profile.stream.codec = "hevc_nvenc".to_string();
        assert_eq!(
            VideoSpec::for_stream(&profile).conversion().format,
            YuvFormat::Nv12
        );
    }

    #[test]
    fn encoder_args_apply_configured_options_per_codec() {
        let hevc_config = EncoderConfig {
            preset: Some(EncoderPreset::P7),
            tune: Some(EncoderTune::Uhq),
            encoder_profile: Some(EncoderProfile::Main),
            b_frames: Some(4),
            multipass: Some(EncoderMultipass::Qres),
            lookahead: Some(24),
            aq: Some(EncoderAq::SpatialTemporal),
            ..Default::default()
        };
        let hevc = encode_args("hevc_nvenc", true, 20, &hevc_config);
        assert_eq!(arg_value(&hevc, "-preset"), Some("p7"));
        assert_eq!(arg_value(&hevc, "-tune"), Some("uhq"));
        assert_eq!(arg_value(&hevc, "-profile:v"), Some("main"));
        assert_eq!(arg_value(&hevc, "-bf"), Some("0"));
        assert_eq!(arg_value(&hevc, "-multipass"), Some("qres"));
        assert_eq!(arg_value(&hevc, "-rc-lookahead"), Some("24"));
        assert_eq!(arg_value(&hevc, "-spatial-aq"), Some("1"));
        assert_eq!(arg_value(&hevc, "-temporal-aq"), Some("1"));

        let h264_config = EncoderConfig {
            preset: Some(EncoderPreset::P5),
            tune: Some(EncoderTune::Hq),
            encoder_profile: Some(EncoderProfile::High),
            b_frames: Some(4),
            multipass: Some(EncoderMultipass::Fullres),
            lookahead: Some(16),
            aq: Some(EncoderAq::Spatial),
            ..Default::default()
        };
        let h264 = encode_args("h264_nvenc", false, 0, &h264_config);
        assert_eq!(arg_value(&h264, "-preset"), Some("p5"));
        assert_eq!(arg_value(&h264, "-profile:v"), Some("high"));
        assert_eq!(arg_value(&h264, "-bf"), Some("4"));
        assert_eq!(arg_value(&h264, "-multipass"), Some("fullres"));
        assert_eq!(arg_value(&h264, "-rc-lookahead"), Some("16"));
        assert_eq!(arg_value(&h264, "-spatial-aq"), Some("1"));
        assert_eq!(arg_value(&h264, "-temporal-aq"), None);

        let x264 = EncoderConfig {
            preset: Some(EncoderPreset::Slow),
            tune: Some(EncoderTune::Film),
            encoder_profile: Some(EncoderProfile::High),
            b_frames: Some(5),
            multipass: Some(EncoderMultipass::Fullres),
            lookahead: Some(40),
            aq: Some(EncoderAq::DarkBias),
            ..Default::default()
        };
        let recording = encode_args("libx264", true, 18, &x264);
        assert_eq!(arg_value(&recording, "-preset"), Some("slow"));
        assert_eq!(arg_value(&recording, "-tune"), Some("film"));
        assert_eq!(arg_value(&recording, "-profile:v"), Some("high"));
        assert_eq!(arg_value(&recording, "-crf"), Some("18"));
        assert_eq!(arg_value(&recording, "-bf"), Some("5"));
        assert_eq!(arg_value(&recording, "-rc-lookahead"), Some("40"));
        assert_eq!(arg_value(&recording, "-aq-mode"), Some("3"));
        assert!(!recording.iter().any(|a| a == "-multipass"));
    }

    #[test]
    fn invalid_configured_dimensions_fall_back_to_canvas() {
        assert_eq!(resolve_output_dimension(32, 1920, MIN_OUTPUT_WIDTH), 1920);
        assert_eq!(resolve_output_dimension(0, 1920, MIN_OUTPUT_WIDTH), 1920);
        assert_eq!(resolve_output_dimension(0, 1080, MIN_OUTPUT_HEIGHT), 1080);
        assert_eq!(resolve_output_dimension(1280, 1920, MIN_OUTPUT_WIDTH), 1280);
        assert_eq!(resolve_output_dimension(720, 1080, MIN_OUTPUT_HEIGHT), 720);
        // Tiny canvases are clamped to the encoder minimum and padded to a multiple of four.
        assert_eq!(resolve_output_dimension(0, 2, MIN_OUTPUT_HEIGHT), 92);
    }

    #[test]
    fn zero_configured_fps_follows_canvas() {
        assert_eq!(resolve_fps(0, 60), 60);
        assert_eq!(resolve_fps(0, 0), 1);
        assert_eq!(resolve_fps(30, 60), 30);
    }

    #[test]
    fn recording_is_not_empty() {
        let mut profile = Profile::default();
        profile.canvas.width = 320;
        profile.canvas.height = 180;
        profile.canvas.fps = 30;
        let dir = std::env::temp_dir().join(format!("camerino-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        profile.recording.directory = dir.to_string_lossy().into_owned();
        // Values below the encoder minimum must not break the output.
        profile.recording.width = 32;
        profile.recording.height = 0;
        profile.recording.fps = 30;
        profile.recording.codec = "libx264".to_string();
        let handle = start_recording(&profile, Vec::new()).unwrap();
        let OutputKind::Recording { path } = &handle.kind;
        let path = path.clone();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for i in 0..15 {
            handle.send_video(frame.clone());
            let _ = handle.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(10));
            if i == 14 {
                let mid = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                assert!(
                    mid > 0,
                    "recording stayed empty while running: {}",
                    path.display()
                );
            }
        }
        handle.stop();
        let len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let _ = fs::remove_dir_all(&dir);
        assert!(len > 0, "recording is empty: {}", path.display());
    }

    fn shared_test_config(dir: &Path) -> RecordingConfig {
        RecordingConfig {
            directory: dir.to_string_lossy().into_owned(),
            filename_pattern: "shared.mp4".to_string(),
            ..Default::default()
        }
    }

    fn shared_test_spec() -> VideoSpec {
        VideoSpec {
            out_w: 320,
            out_h: 180,
            fps: 20,
            codec: "libx264".to_string(),
            bitrate_kbps: 500,
            keyframe_seconds: 1,
            encoder: EncoderConfig::default(),
        }
    }

    fn ffprobe_video_frames(path: &Path) -> usize {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-count_frames",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=nb_read_frames",
                "-of",
                "default=nw=1:nk=1",
            ])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0)
    }

    #[test]
    fn shared_encoder_recording_is_not_empty() {
        let dir = std::env::temp_dir().join(format!("camerino-shared-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let rec = shared_test_config(&dir);
        let encoder = SharedVideoEncoder::new(shared_test_spec()).unwrap();
        let sink = start_shared_recording_sink(&rec, Vec::new(), &encoder, 1).unwrap();
        let path = sink.path.clone();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for _ in 0..45 {
            encoder.send_video(frame.clone());
            let _ = sink.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        sink.stop(&encoder);
        encoder.stop();
        let len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let frames = ffprobe_video_frames(&path);
        let _ = fs::remove_dir_all(&dir);
        assert!(len > 0, "shared recording is empty: {}", path.display());
        assert!(frames > 0, "shared recording has no video frames");
    }

    #[test]
    fn shared_stream_sink_sends_flv_tags_over_rtmp_without_exposing_key() {
        let server = FakeRtmpServer::start(ServerMode::Normal);
        let profile = stream_test_profile(server.url("live/app"));
        let key = "super-secret-stream-key";
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let sink = spawn_stream_sink(&profile, key, &encoder, 3).unwrap();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for _ in 0..60 {
            encoder.send_video(frame.clone());
            let _ = sink.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        assert!(
            wait_for(Duration::from_secs(5), || {
                server.connections().first().is_some_and(|record| {
                    !record.script.is_empty()
                        && !record.video.is_empty()
                        && !record.audio.is_empty()
                        && record.ping_responses > 0
                        && record.acks > 0
                })
            }),
            "server did not receive script, audio, video, ping response and ack"
        );
        sink.stop(&encoder);
        encoder.stop();

        let connections = server.connections();
        assert!(!connections.is_empty());
        let record = &connections[0];
        assert_eq!(record.app, "live/app");
        assert!(record.tc_url.ends_with("/live/app"));
        assert_eq!(record.publish_name, key);
        let script = record
            .script
            .iter()
            .find(|payload| {
                payload.windows(13).any(|w| w == b"@setDataFrame")
                    && payload.windows(10).any(|w| w == b"onMetaData")
            })
            .expect("missing onMetaData script tag");
        for field in [
            b"width".as_slice(),
            b"height",
            b"framerate",
            b"videocodecid",
            b"audiocodecid",
            b"audiosamplerate",
            b"stereo",
        ] {
            assert!(
                script.windows(field.len()).any(|window| window == field),
                "metadata missing field {}",
                String::from_utf8_lossy(field)
            );
        }
        assert!(record.ping_requests > 0);

        let audio_sequence = &record.audio[0];
        assert_eq!(audio_sequence.1[0], 0xaf);
        assert_eq!(audio_sequence.1[1], 0x00);
        assert_eq!(audio_sequence.1.len(), 4);
        assert_eq!(&audio_sequence.1[2..4], &[0x11, 0x90]);
        assert_eq!(audio_sequence.0, 0);
        assert!(record.audio.len() > 2);
        assert!(record.audio[1..]
            .iter()
            .all(|(_, payload)| payload[0] == 0xaf && payload[1] == 0x01 && payload.len() > 2));
        let mut last_audio_ts = 0;
        for (timestamp, _) in &record.audio[1..] {
            assert!(
                *timestamp >= last_audio_ts,
                "audio timestamps went backwards"
            );
            last_audio_ts = *timestamp;
        }
        let first_video = &record.video[0];
        assert_eq!(first_video.1[0], 0x17);
        assert_eq!(first_video.1[1], 0x00);
        assert_eq!(first_video.0, 0);
        let video_key = record
            .video
            .iter()
            .find(|(_, payload)| payload.len() > 2 && payload[1] == 1 && payload[0] >> 4 == 1)
            .expect("missing video keyframe");
        assert_eq!(video_key.0, 0);
        let mut last_video_ts = 0;
        for (timestamp, payload) in &record.video {
            if payload.len() > 2 && payload[1] == 1 {
                assert!(
                    *timestamp >= last_video_ts,
                    "video timestamps went backwards"
                );
                last_video_ts = *timestamp;
            }
        }

        let flv = build_flv_from_record(record);
        let dir =
            std::env::temp_dir().join(format!("camerino-rtmp-stream-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let out_path = dir.join("out.flv");
        fs::write(&out_path, &flv).unwrap();
        let frames = ffprobe_video_frames(&out_path);
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,codec_name,sample_rate,channels",
                "-of",
                "csv=p=0",
            ])
            .arg(&out_path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let audio_lines: Vec<&str> = text
            .lines()
            .filter(|line| line.split(',').any(|field| field == "audio"))
            .collect();
        let decode = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&out_path)
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(frames > 0, "reconstructed FLV has no video frames");
        assert_eq!(audio_lines.len(), 1, "expected one audio stream: {text}");
        assert_eq!(audio_lines[0], "aac,audio,48000,2");
        assert!(
            decode.status.success(),
            "AAC/FLV decode failed: {}",
            String::from_utf8_lossy(&decode.stderr)
        );
    }

    #[test]
    fn shared_recording_is_playable_fragmented_mp4_after_truncation() {
        let dir = std::env::temp_dir().join(format!(
            "camerino-fragmented-mp4-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rec = RecordingConfig {
            directory: dir.to_string_lossy().into_owned(),
            filename_pattern: "fragmented.mp4".to_string(),
            ..Default::default()
        };
        let encoder = SharedVideoEncoder::new(shared_test_spec()).unwrap();
        let sink = start_shared_recording_sink(&rec, Vec::new(), &encoder, 6).unwrap();
        let path = sink.path.clone();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for _ in 0..55 {
            encoder.send_video(frame.clone());
            let _ = sink.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        let sink_error = sink.error();
        sink.stop(&encoder);
        encoder.stop();
        assert_eq!(sink_error, None);

        let data = fs::read(&path).unwrap();
        let boxes = top_level_boxes(&data);
        let kinds: Vec<&str> = boxes.iter().map(|(kind, _, _)| kind.as_str()).collect();
        assert_eq!(kinds[0], "ftyp");
        assert_eq!(kinds[1], "moov");
        let moov_count = kinds.iter().filter(|kind| **kind == "moov").count();
        let moof_count = kinds.iter().filter(|kind| **kind == "moof").count();
        let mdat_count = kinds.iter().filter(|kind| **kind == "mdat").count();
        assert_eq!(moov_count, 1, "moov must remain empty at start: {kinds:?}");
        assert!(moof_count >= 2, "expected multiple fragments: {kinds:?}");
        assert_eq!(mdat_count, moof_count);
        assert!(!kinds.contains(&"mfra"));
        for pair in boxes.iter().skip(2).collect::<Vec<_>>().chunks(2) {
            if pair.len() == 2 {
                assert_eq!(pair[0].0, "moof");
                assert_eq!(pair[1].0, "mdat");
            }
        }

        let frames = ffprobe_video_frames(&path);
        assert!(
            frames > 20,
            "expected frames across fragments, got {frames}"
        );
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,codec_name,sample_rate,channels",
                "-of",
                "csv=p=0",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let probe_text = String::from_utf8_lossy(&probe.stdout);
        assert!(probe_text.contains("h264,video"), "{probe_text}");
        assert!(probe_text.contains("aac,audio,48000,2"), "{probe_text}");
        let decode = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        assert!(
            decode.status.success(),
            "recording decode failed: {}",
            String::from_utf8_lossy(&decode.stderr)
        );

        let first_moof = boxes.iter().find(|(kind, _, _)| kind == "moof").unwrap();
        let first_mdat = boxes.iter().find(|(kind, _, _)| kind == "mdat").unwrap();
        let cut = first_mdat.1 + first_mdat.2;
        assert!(cut < first_moof.1 + first_moof.2 + first_mdat.2 + 1);
        let truncated_path = dir.join("truncated.mp4");
        fs::write(&truncated_path, &data[..cut]).unwrap();
        let truncated_frames = ffprobe_video_frames(&truncated_path);
        assert!(
            truncated_frames > 0 && truncated_frames < frames,
            "truncated fragment should keep early frames: {truncated_frames} vs {frames}"
        );
        let truncated_decode = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&truncated_path)
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        assert!(
            truncated_decode.status.success(),
            "truncated recording failed to decode: {}",
            String::from_utf8_lossy(&truncated_decode.stderr)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn trun_has_composition_offsets(data: &[u8]) -> bool {
        fn walk(data: &[u8], start: usize, end: usize) -> bool {
            let mut pos = start;
            while pos + 8 <= end {
                let size =
                    u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                        as usize;
                if size < 8 || pos + size > end {
                    break;
                }
                let kind = &data[pos + 4..pos + 8];
                if kind == b"trun" && pos + 16 <= end {
                    let flags =
                        u32::from_be_bytes([0, data[pos + 9], data[pos + 10], data[pos + 11]]);
                    let count = u32::from_be_bytes([
                        data[pos + 12],
                        data[pos + 13],
                        data[pos + 14],
                        data[pos + 15],
                    ]) as usize;
                    if flags & 0x800 != 0 && count > 0 {
                        let mut entry = pos + 20;
                        for _ in 0..count {
                            if entry + 16 > end {
                                break;
                            }
                            let cts = i32::from_be_bytes([
                                data[entry + 12],
                                data[entry + 13],
                                data[entry + 14],
                                data[entry + 15],
                            ]);
                            if cts != 0 {
                                return true;
                            }
                            entry += 16;
                        }
                    }
                }
                if (kind == b"moof" || kind == b"traf") && walk(data, pos + 8, pos + size) {
                    return true;
                }
                pos += size;
            }
            false
        }
        walk(data, 0, data.len())
    }

    #[test]
    fn shared_recording_preserves_b_frame_composition_offsets() {
        let dir =
            std::env::temp_dir().join(format!("camerino-bframes-mp4-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let rec = RecordingConfig {
            directory: dir.to_string_lossy().into_owned(),
            filename_pattern: "bframes.mp4".to_string(),
            ..Default::default()
        };
        let mut spec = shared_test_spec();
        spec.encoder = EncoderConfig {
            tune: Some(EncoderTune::None),
            b_frames: Some(2),
            ..Default::default()
        };
        let encoder = SharedVideoEncoder::new(spec).unwrap();
        let sink = start_shared_recording_sink(&rec, Vec::new(), &encoder, 7).unwrap();
        let path = sink.path.clone();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for _ in 0..50 {
            encoder.send_video(frame.clone());
            let _ = sink.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        let sink_error = sink.error();
        sink.stop(&encoder);
        encoder.stop();
        assert_eq!(sink_error, None);
        let data = fs::read(&path).unwrap();
        assert!(
            trun_has_composition_offsets(&data),
            "expected nonzero composition_time_offset for B-frames"
        );
        let decode = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        assert!(
            decode.status.success(),
            "B-frame recording failed to decode: {}",
            String::from_utf8_lossy(&decode.stderr)
        );
        assert!(ffprobe_video_frames(&path) > 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stream_sink_url_validation_rejects_non_rtmp_urls() {
        let mut profile = Profile::default();
        profile.stream.url = "/tmp/out.flv".to_string();
        assert!(validate_stream_url(&profile).is_err());
        profile.stream.url = "http://host/app".to_string();
        assert!(validate_stream_url(&profile).is_err());
        profile.stream.url = "rtmp://host/app".to_string();
        assert!(validate_stream_url(&profile).is_ok());
    }

    #[test]
    fn shared_recording_keeps_separate_audio_tracks() {
        let dir = std::env::temp_dir().join(format!(
            "camerino-shared-tracks-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let rec = RecordingConfig {
            directory: dir.to_string_lossy().into_owned(),
            filename_pattern: "shared-tracks.mp4".to_string(),
            separate_audio_tracks: true,
            ..Default::default()
        };
        let encoder = SharedVideoEncoder::new(shared_test_spec()).unwrap();
        let tracks = vec![
            ("system".to_string(), "System".to_string()),
            ("mic".to_string(), "Mic".to_string()),
        ];
        let sink = start_shared_recording_sink(&rec, tracks, &encoder, 4).unwrap();
        let path = sink.path.clone();
        assert_eq!(sink.audio_txs.len(), 3);
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for _ in 0..45 {
            encoder.send_video(frame.clone());
            for tx in &sink.audio_txs {
                let _ = tx.send(audio.clone());
            }
            thread::sleep(Duration::from_millis(8));
        }
        sink.stop(&encoder);
        encoder.stop();
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let audio_streams = text.lines().filter(|l| l.trim() == "audio").count();
        let video_streams = text.lines().filter(|l| l.trim() == "video").count();
        let tags = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream_tags=name",
                "-of",
                "json",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&tags.stdout).unwrap();
        let names: Vec<&str> = json["streams"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|stream| stream["tags"]["name"].as_str())
            .collect();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(video_streams, 1, "expected one video stream: {text}");
        assert_eq!(audio_streams, 3, "expected mixed + 2 track streams: {text}");
        assert_eq!(names, vec!["System", "Mic"]);
    }

    #[test]
    fn shared_recording_attaches_mid_stream_at_keyframe() {
        let dir = std::env::temp_dir().join(format!(
            "camerino-shared-attach-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let rec = shared_test_config(&dir);
        let encoder = SharedVideoEncoder::new(shared_test_spec()).unwrap();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        for _ in 0..25 {
            encoder.send_video(frame.clone());
            thread::sleep(Duration::from_millis(8));
        }
        let sink = start_shared_recording_sink(&rec, Vec::new(), &encoder, 2).unwrap();
        let path = sink.path.clone();
        let audio = vec![0.0f32; 960 * 2];
        for _ in 0..40 {
            encoder.send_video(frame.clone());
            let _ = sink.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        sink.stop(&encoder);
        encoder.stop();
        let len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let frames = ffprobe_video_frames(&path);
        let _ = fs::remove_dir_all(&dir);
        assert!(len > 0, "mid-stream shared recording is empty");
        assert!(
            frames > 0,
            "mid-stream shared recording has no video frames"
        );
    }

    #[test]
    fn stream_sink_can_reattach_to_running_shared_encoder() {
        let server = FakeRtmpServer::start(ServerMode::Normal);
        let profile = stream_test_profile(server.url("app"));
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let first = spawn_stream_sink(&profile, "first-key", &encoder, 11).unwrap();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for _ in 0..30 {
            encoder.send_video(frame.clone());
            let _ = first.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        assert!(wait_for(Duration::from_secs(5), || {
            server
                .connections()
                .first()
                .is_some_and(|record| !record.video.is_empty())
        }));
        first.abort(&encoder);
        let second = spawn_stream_sink(&profile, "second-key", &encoder, 12).unwrap();
        for _ in 0..45 {
            encoder.send_video(frame.clone());
            let _ = second.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        assert!(
            wait_for(Duration::from_secs(5), || {
                let connections = server.connections();
                connections.len() >= 2
                    && connections[1].publish_name == "second-key"
                    && !connections[1].video.is_empty()
                    && !connections[1].audio.is_empty()
            }),
            "replacement stream sink received no video"
        );
        second.stop(&encoder);
        encoder.stop();
        let connections = server.connections();
        let record = &connections[1];
        assert_eq!(record.video[0].0, 0);
        assert_eq!(record.video[0].1[0], 0x17);
        assert_eq!(
            record.video[0].1[1], 0x00,
            "late sink missed sequence header"
        );
        let first_keyframe = record
            .video
            .iter()
            .find(|(_, payload)| payload.len() > 2 && payload[1] == 1 && payload[0] >> 4 == 1)
            .expect("late sink received no keyframe");
        assert_eq!(first_keyframe.0, 0, "video timestamp was not normalized");
        assert_eq!(record.audio[0].0, 0);
        assert_eq!(record.audio[0].1[1], 0x00);
    }

    #[test]
    fn encoder_restart_at_lower_ladder_rung_feeds_replacement_sink() {
        let server = FakeRtmpServer::start(ServerMode::Normal);
        let profile = stream_test_profile(server.url("app"));
        let ladder = bitrate_ladder_kbps(profile.stream.bitrate_kbps);
        assert_eq!(ladder, vec![500, 400, 300]);

        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let first = spawn_stream_sink(&profile, "low-ladder-key", &encoder, 21).unwrap();
        for _ in 0..30 {
            encoder.send_video(frame.clone());
            let _ = first.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        assert!(wait_for(Duration::from_secs(5), || {
            server
                .connections()
                .first()
                .is_some_and(|record| !record.video.is_empty())
        }));
        first.abort(&encoder);
        encoder.stop();

        let mut lower_spec = VideoSpec::for_stream(&profile);
        lower_spec.bitrate_kbps = ladder[1];
        let lower = SharedVideoEncoder::new(lower_spec).unwrap();
        let second = spawn_stream_sink(&profile, "low-ladder-key", &lower, 22).unwrap();
        for _ in 0..45 {
            lower.send_video(frame.clone());
            let _ = second.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        assert!(
            wait_for(Duration::from_secs(5), || {
                server
                    .connections()
                    .get(1)
                    .is_some_and(|record| !record.video.is_empty())
            }),
            "replacement lower-bitrate stream sink received no video"
        );
        second.stop(&lower);
        lower.stop();
    }

    #[test]
    fn sink_progress_watchdog_detects_stall() {
        let t0 = Instant::now();
        let progress = Arc::new(AtomicU64::new(0));
        let mut watchdog = SinkProgress::new(progress.clone(), t0);
        let timeout = Duration::from_secs(10);
        assert!(!watchdog.stalled(t0 + Duration::from_secs(9), timeout));
        progress.fetch_add(1, Ordering::Relaxed);
        assert!(!watchdog.stalled(t0 + Duration::from_secs(9), timeout));
        assert!(!watchdog.stalled(t0 + Duration::from_secs(18), timeout));
        assert!(watchdog.stalled(t0 + Duration::from_secs(19), timeout));
    }

    #[test]
    fn stream_stall_timeout_covers_keyframe_interval() {
        let mut profile = Profile::default();
        profile.stream.keyframe_seconds = 2;
        assert_eq!(stream_stall_timeout(&profile), Duration::from_secs(10));
        profile.stream.keyframe_seconds = 12;
        assert_eq!(stream_stall_timeout(&profile), Duration::from_secs(17));
    }

    #[test]
    fn stream_sink_health_reports_video_stall() {
        let server = FakeRtmpServer::start(ServerMode::Normal);
        let profile = stream_test_profile(server.url("app"));
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let mut sink = spawn_stream_sink(&profile, "key", &encoder, 7).unwrap();
        thread::sleep(Duration::from_millis(50));
        assert!(sink
            .check_health(Instant::now(), Duration::from_millis(10))
            .is_err());
        sink.abort(&encoder);
        encoder.stop();
    }

    #[test]
    fn stream_sink_health_reports_connection_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let profile = stream_test_profile(format!("rtmp://127.0.0.1:{port}/app"));
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let mut sink = spawn_stream_sink(&profile, "key", &encoder, 8).unwrap();
        let mut error = None;
        assert!(
            wait_for(Duration::from_secs(5), || {
                match sink.check_health(Instant::now(), Duration::from_secs(10)) {
                    Err(reason) => {
                        error = Some(reason);
                        true
                    }
                    Ok(()) => false,
                }
            }),
            "connection failure was not reported"
        );
        let error = error.unwrap();
        assert!(error.contains("RTMP"), "unexpected error: {error}");
        sink.abort(&encoder);
        encoder.stop();
    }

    #[test]
    fn stream_sink_health_reports_server_close_after_publish() {
        let server = FakeRtmpServer::start(ServerMode::CloseAfterPublish);
        let profile = stream_test_profile(server.url("app"));
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let mut sink = spawn_stream_sink(&profile, "key", &encoder, 10).unwrap();
        let mut error = None;
        assert!(
            wait_for(Duration::from_secs(5), || {
                match sink.check_health(Instant::now(), Duration::from_secs(10)) {
                    Err(reason) => {
                        error = Some(reason);
                        true
                    }
                    Ok(()) => false,
                }
            }),
            "server close was not reported"
        );
        let error = error.unwrap();
        assert!(
            error.contains("RTMP connection closed") || error.contains("RTMP"),
            "unexpected error: {error}"
        );
        sink.abort(&encoder);
        encoder.stop();
    }

    #[test]
    fn stream_sink_reports_publish_rejection_without_key() {
        for mode in [
            ServerMode::RejectPublishError,
            ServerMode::RejectPublishStatus,
        ] {
            let server = FakeRtmpServer::start(mode);
            let profile = stream_test_profile(server.url("app"));
            let key = "top-secret-key-123";
            let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
            let mut sink = spawn_stream_sink(&profile, key, &encoder, 9).unwrap();
            let mut error = None;
            assert!(
                wait_for(Duration::from_secs(5), || {
                    match sink.check_health(Instant::now(), Duration::from_secs(10)) {
                        Err(reason) => {
                            error = Some(reason);
                            true
                        }
                        Ok(()) => false,
                    }
                }),
                "publish rejection was not reported"
            );
            let error = error.unwrap();
            assert!(
                error.contains("RTMP publish rejected"),
                "unexpected error: {error}"
            );
            assert!(error.contains("BadName"), "unexpected error: {error}");
            assert!(!error.contains(key), "stream key leaked in error: {error}");
            assert!(error.contains("***"), "expected redacted key: {error}");
            sink.abort(&encoder);
            encoder.stop();
        }
    }

    #[test]
    fn rtmp_stream_sink_works_over_tls_with_custom_ca() {
        let server = FakeRtmpServer::start_tls(ServerMode::Normal);
        let ca_path = ca_cert_path("trusted");
        let file_db = gio::TlsFileDatabase::new(&ca_path).unwrap();
        let database: gio::TlsDatabase = file_db.upcast();
        let profile = stream_test_profile(server.url("app"));
        let key = "tls-secret-key";
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let sink = spawn_stream_sink_with_database(&profile, key, &encoder, 31, &database).unwrap();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for _ in 0..50 {
            encoder.send_video(frame.clone());
            let _ = sink.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        assert!(
            wait_for(Duration::from_secs(5), || {
                server
                    .connections()
                    .first()
                    .is_some_and(|record| !record.video.is_empty())
            }),
            "TLS stream sink delivered no video"
        );
        sink.stop(&encoder);
        encoder.stop();
        let _ = fs::remove_file(&ca_path);
        let connections = server.connections();
        assert_eq!(connections[0].publish_name, key);
        assert!(!connections[0].audio.is_empty());
    }

    #[test]
    fn rtmps_stream_sink_rejects_untrusted_certificate() {
        let server = FakeRtmpServer::start_tls(ServerMode::Normal);
        let profile = stream_test_profile(server.url("app"));
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let mut sink = spawn_stream_sink(&profile, "key", &encoder, 32).unwrap();
        let mut error = None;
        assert!(
            wait_for(Duration::from_secs(5), || {
                match sink.check_health(Instant::now(), Duration::from_secs(10)) {
                    Err(reason) => {
                        error = Some(reason);
                        true
                    }
                    Ok(()) => false,
                }
            }),
            "untrusted certificate was not rejected"
        );
        let error = error.unwrap();
        assert!(
            error.contains("RTMPS") || error.contains("TLS"),
            "unexpected error: {error}"
        );
        sink.abort(&encoder);
        encoder.stop();
    }

    #[test]
    fn nvenc_stream_and_recording_encode_h264_and_hevc() {
        let dir = std::env::temp_dir().join(format!("camerino-nvenc-test-{}", std::process::id()));

        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let frame = VideoFrame::new(vec![128u8; 320 * 180 * 3 / 2]);
        let audio = vec![0.0f32; 960 * 2];
        for (codec, options) in [
            ("h264_nvenc", None),
            ("hevc_nvenc", None),
            (
                "h264_nvenc",
                Some(EncoderConfig {
                    preset: Some(EncoderPreset::P5),
                    tune: Some(EncoderTune::Hq),
                    encoder_profile: Some(EncoderProfile::High),
                    b_frames: Some(2),
                    multipass: Some(EncoderMultipass::Fullres),
                    lookahead: Some(4),
                    aq: Some(EncoderAq::SpatialTemporal),
                    ..Default::default()
                }),
            ),
        ] {
            let mut spec = shared_test_spec();
            spec.codec = codec.to_string();
            let check_color = options.is_some();
            if let Some(mut options) = options {
                options.color_space = Some(ColorSpace::Bt601);
                options.color_range = Some(ColorRange::Full);
                spec.encoder = options;
            }
            let codec_kind = EncoderCodec::from_id(&spec.codec);
            let resolved = spec.encoder.resolved(codec_kind, EncoderOutput::Streaming);
            let params = EncoderParams {
                codec: codec_kind,
                width: spec.out_w,
                height: spec.out_h,
                fps: spec.fps,
                bitrate_kbps: spec.bitrate_kbps,
                keyframe_seconds: spec.keyframe_seconds,
                resolved,
            };
            let mut encoder = VideoEncoder::new(&params).unwrap();
            assert!(encoder.sequence_header_payload().len() > 4);
            let mut frames = Vec::new();
            for index in 0..25u64 {
                frames.extend(
                    encoder
                        .encode_frame(frame.data(), index)
                        .unwrap_or_else(|e| panic!("{codec} frame {index}: {e}")),
                );
            }
            frames.extend(encoder.flush().unwrap());
            assert_eq!(frames.len(), 25, "{codec}: expected all frames");
            let mut last_timestamp = 0;
            for encoded in &frames {
                assert!(encoded.timestamp_ms >= last_timestamp);
                last_timestamp = encoded.timestamp_ms;
            }
            assert!(frames[0].keyframe);
            assert_eq!(frames[0].timestamp_ms, 0);
            assert!(frames
                .iter()
                .any(|encoded| encoded.timestamp_ms >= 1000 && encoded.keyframe));
            let mut flv = Vec::new();
            flv.extend_from_slice(&[b'F', b'L', b'V', 1, 5, 0, 0, 0, 9, 0, 0, 0, 0]);
            append_flv_tag(&mut flv, 9, 0, encoder.sequence_header_payload());
            for encoded in &frames {
                append_flv_tag(&mut flv, 9, encoded.timestamp_ms, &encoded.payload);
            }
            let flv_path = dir.join(format!(
                "{codec}-{}.flv",
                if check_color { "opts" } else { "base" }
            ));
            fs::write(&flv_path, &flv).unwrap();
            let count = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-count_frames",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "stream=nb_read_frames",
                    "-of",
                    "default=nw=1:nk=1",
                ])
                .arg(&flv_path)
                .output()
                .unwrap();
            let decoded_frames: usize = String::from_utf8_lossy(&count.stdout)
                .trim()
                .parse()
                .unwrap_or(0);
            assert_eq!(decoded_frames, 25, "{codec}: decoded frame count");
            let decode = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&flv_path)
                .args(["-f", "null", "-"])
                .output()
                .unwrap();
            assert!(
                decode.status.success(),
                "{codec} direct decode failed: {}",
                String::from_utf8_lossy(&decode.stderr)
            );
            assert!(
                decode.stderr.is_empty(),
                "{codec} direct decode warnings: {}",
                String::from_utf8_lossy(&decode.stderr)
            );
            if check_color {
                let probe = Command::new("ffprobe")
                    .args([
                        "-v",
                        "error",
                        "-show_entries",
                        "stream=color_range,color_space",
                        "-of",
                        "default=nw=1",
                    ])
                    .arg(&flv_path)
                    .output()
                    .unwrap();
                let text = String::from_utf8_lossy(&probe.stdout);
                assert!(text.contains("color_range=pc"), "{text}");
                assert!(text.contains("color_space=smpte170m"), "{text}");
            }
        }

        let server = FakeRtmpServer::start(ServerMode::Normal);
        let mut profile = stream_test_profile(server.url("live"));
        profile.stream.codec = "h264_nvenc".to_string();
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let sink = spawn_stream_sink(&profile, "nvenc-key", &encoder, 41).unwrap();
        for _ in 0..50 {
            encoder.send_video(frame.clone());
            let _ = sink.audio_txs[0].send(audio.clone());
            thread::sleep(Duration::from_millis(8));
        }
        assert!(wait_for(Duration::from_secs(5), || {
            server
                .connections()
                .first()
                .is_some_and(|record| !record.video.is_empty())
        }));
        let sink_error = sink.rtmp.error();
        sink.stop(&encoder);
        encoder.stop();
        assert_eq!(sink_error, None);
        let record = server.connections().remove(0);
        let flv = build_flv_from_record(&record);
        let flv_path = dir.join("stream.flv");
        fs::write(&flv_path, &flv).unwrap();
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(&flv_path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&probe.stdout);
        assert!(text.contains("h264"), "unexpected NVENC stream: {text}");
        let decode = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&flv_path)
            .args(["-f", "null", "-"])
            .output()
            .unwrap();
        assert!(
            decode.status.success(),
            "NVENC stream decode failed: {}",
            String::from_utf8_lossy(&decode.stderr)
        );

        for codec in ["h264_nvenc", "hevc_nvenc"] {
            let rec = RecordingConfig {
                directory: dir.to_string_lossy().into_owned(),
                filename_pattern: format!("{codec}.mp4"),
                ..Default::default()
            };
            let mut spec = shared_test_spec();
            spec.codec = codec.to_string();
            let encoder = SharedVideoEncoder::new(spec).unwrap();
            let sink = start_shared_recording_sink(&rec, Vec::new(), &encoder, 42).unwrap();
            let path = sink.path.clone();
            for _ in 0..45 {
                encoder.send_video(frame.clone());
                let _ = sink.audio_txs[0].send(audio.clone());
                thread::sleep(Duration::from_millis(8));
            }
            let sink_error = sink.error();
            sink.stop(&encoder);
            encoder.stop();
            assert_eq!(sink_error, None, "{codec}: {sink_error:?}");
            let probe = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_name,codec_tag_string",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&path)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&probe.stdout);
            let expected = if codec == "hevc_nvenc" {
                "hevc"
            } else {
                "h264"
            };
            assert!(text.contains(expected), "{codec}: {text}");
            let frames = ffprobe_video_frames(&path);
            assert!(frames > 0, "{codec}: no frames");
            let decode = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-f", "null", "-"])
                .output()
                .unwrap();
            assert!(
                decode.status.success(),
                "{codec} recording decode failed: {}",
                String::from_utf8_lossy(&decode.stderr)
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
