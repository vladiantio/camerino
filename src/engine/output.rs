use crate::config::{
    recording_directory, ColorRange, ColorSpace, EncoderCodec, EncoderConfig, EncoderOutput,
    Profile, RecordingConfig,
};
use crate::engine::frame::VideoFrame;
use crate::engine::gl::{YuvConversionSpec, YuvFormat};
use crate::engine::rtmp::{self, RtmpPump, RtmpShared, RtmpTarget};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type SpawnOutput = (Child, Option<ChildStdin>, Option<ChildStdout>, Vec<File>);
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

fn spawn_ffmpeg(
    args: &[String],
    pipe_count: usize,
    capture_stdout: bool,
) -> Result<SpawnOutput, String> {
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
    cmd.stdin(Stdio::piped());
    if capture_stdout {
        cmd.stdout(Stdio::piped());
    } else {
        cmd.stdout(Stdio::null());
    }
    cmd.stderr(Stdio::inherit());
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
    let stdout = if capture_stdout {
        child.stdout.take()
    } else {
        None
    };
    Ok((child, stdin, stdout, write_ends))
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
const TS_SCAN_BYTES: usize = 16384;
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

struct TsChunk {
    data: Vec<u8>,
    keyframe_start: bool,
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
    tx: SyncSender<Arc<TsChunk>>,
    resync: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
    metrics: Arc<SinkMetrics>,
    awaiting_keyframe: bool,
}

struct TsSinkClient {
    tx: SyncSender<Arc<TsChunk>>,
    resync: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
    metrics: Arc<SinkMetrics>,
}

struct TsSinkWriter {
    handle: JoinHandle<()>,
}

impl TsSinkWriter {
    fn join(self) {
        let _ = self.handle.join();
    }
}

fn spawn_ts_sink(stdin: ChildStdin) -> Result<(TsSinkClient, TsSinkWriter), String> {
    let (tx, rx) = sync_channel::<Arc<TsChunk>>(TS_CHUNK_QUEUE);
    let resync = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(AtomicU64::new(0));
    let metrics = SinkMetrics::new();
    let writer_resync = resync.clone();
    let writer_metrics = metrics.clone();
    let handle = thread::Builder::new()
        .name("camerino-ts-writer".into())
        .spawn(move || {
            let mut stdin = stdin;
            while let Ok(chunk) = rx.recv() {
                writer_metrics.queued.fetch_sub(1, Ordering::Relaxed);
                if writer_resync.load(Ordering::SeqCst) {
                    if !chunk.keyframe_start {
                        continue;
                    }
                    writer_resync.store(false, Ordering::SeqCst);
                }
                *writer_metrics.blocked_since.lock().unwrap() = Some(Instant::now());
                let result = stdin.write_all(&chunk.data);
                *writer_metrics.blocked_since.lock().unwrap() = None;
                if result.is_err() {
                    break;
                }
            }
            let _ = stdin.flush();
        })
        .map_err(|e| format!("thread spawn failed: {e}"))?;
    Ok((
        TsSinkClient {
            tx,
            resync,
            started,
            progress,
            metrics,
        },
        TsSinkWriter { handle },
    ))
}

fn parse_pat_program_map_pid(payload: &[u8]) -> Option<u16> {
    let ptr = *payload.first()? as usize;
    let sec = payload.get(1 + ptr..)?;
    if sec.len() < 12 || sec[0] != 0x00 {
        return None;
    }
    let section_len = (((sec[1] & 0x0f) as usize) << 8) | sec[2] as usize;
    let total = 3 + section_len;
    if total > sec.len() || total < 12 {
        return None;
    }
    let end = total - 4;
    let mut i = 8;
    while i + 4 <= end {
        let program = ((sec[i] as u16) << 8) | sec[i + 1] as u16;
        let pid = (((sec[i + 2] & 0x1f) as u16) << 8) | sec[i + 3] as u16;
        if program != 0 {
            return Some(pid);
        }
        i += 4;
    }
    None
}

fn parse_pmt_video_pid(payload: &[u8]) -> Option<u16> {
    let ptr = *payload.first()? as usize;
    let sec = payload.get(1 + ptr..)?;
    if sec.len() < 16 || sec[0] != 0x02 {
        return None;
    }
    let section_len = (((sec[1] & 0x0f) as usize) << 8) | sec[2] as usize;
    let total = 3 + section_len;
    if total > sec.len() || total < 16 {
        return None;
    }
    let end = total - 4;
    let program_info_len = (((sec[10] & 0x0f) as usize) << 8) | sec[11] as usize;
    let mut i = 12 + program_info_len;
    while i + 5 <= end {
        let stream_type = sec[i];
        let pid = (((sec[i + 1] & 0x1f) as u16) << 8) | sec[i + 2] as u16;
        let es_info_len = (((sec[i + 3] & 0x0f) as usize) << 8) | sec[i + 4] as usize;
        if matches!(stream_type, 0x1b | 0x24) {
            return Some(pid);
        }
        i += 5 + es_info_len;
    }
    None
}

fn detect_h264_keyframe(data: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let nal_type = data[i + 3] & 0x1f;
            if nal_type == 5 {
                return true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

fn detect_hevc_keyframe(data: &[u8]) -> bool {
    let mut i = 0;
    while i + 5 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let nal_type = (data[i + 3] >> 1) & 0x3f;
            if (16..=21).contains(&nal_type) {
                return true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

struct TsParser {
    is_hevc: bool,
    pmt_pid: Option<u16>,
    video_pid: Option<u16>,
    pat_packet: Option<Vec<u8>>,
    pmt_packet: Option<Vec<u8>>,
    current_packets: Vec<u8>,
    current_scan: Vec<u8>,
    au_started: bool,
}

impl TsParser {
    fn new(is_hevc: bool) -> Self {
        Self {
            is_hevc,
            pmt_pid: None,
            video_pid: None,
            pat_packet: None,
            pmt_packet: None,
            current_packets: Vec::new(),
            current_scan: Vec::new(),
            au_started: false,
        }
    }

    fn push_packet(&mut self, packet: &[u8; 188], sinks: &Arc<Mutex<HashMap<u64, SinkEntry>>>) {
        let pid = (((packet[1] & 0x1f) as u16) << 8) | packet[2] as u16;
        let pusi = (packet[1] & 0x40) != 0;
        let afc = (packet[3] >> 4) & 0x03;
        let has_payload = afc == 1 || afc == 3;
        if !has_payload {
            return;
        }
        let payload_start = if afc == 3 { 5 + packet[4] as usize } else { 4 };
        if payload_start >= 188 {
            return;
        }
        let payload = &packet[payload_start..];
        if pid == 0 {
            if let Some(pmt_pid) = parse_pat_program_map_pid(payload) {
                self.pmt_pid = Some(pmt_pid);
            }
            self.pat_packet = Some(packet.to_vec());
            return;
        }
        if self.pmt_pid == Some(pid) {
            if let Some(video_pid) = parse_pmt_video_pid(payload) {
                self.video_pid = Some(video_pid);
            }
            self.pmt_packet = Some(packet.to_vec());
            return;
        }
        if self.video_pid != Some(pid) {
            return;
        }
        if pusi {
            self.flush_au(sinks);
            self.au_started = true;
            self.current_packets.clear();
            self.current_scan.clear();
            self.current_packets.extend_from_slice(packet);
            if payload.len() >= 9 && payload[0] == 0 && payload[1] == 0 && payload[2] == 1 {
                let header_len = payload[8] as usize;
                let data_start = 9 + header_len;
                if data_start <= payload.len() {
                    self.append_scan(&payload[data_start..]);
                }
            } else {
                self.append_scan(payload);
            }
        } else if self.au_started {
            self.current_packets.extend_from_slice(packet);
            self.append_scan(payload);
        }
    }

    fn append_scan(&mut self, data: &[u8]) {
        let remaining = TS_SCAN_BYTES.saturating_sub(self.current_scan.len());
        if remaining > 0 {
            let take = remaining.min(data.len());
            self.current_scan.extend_from_slice(&data[..take]);
        }
    }

    fn flush_au(&mut self, sinks: &Arc<Mutex<HashMap<u64, SinkEntry>>>) {
        if !self.au_started || self.current_packets.is_empty() {
            self.au_started = false;
            return;
        }
        let is_key = if self.is_hevc {
            detect_hevc_keyframe(&self.current_scan)
        } else {
            detect_h264_keyframe(&self.current_scan)
        };
        let mut data = Vec::new();
        if is_key {
            if let Some(pat) = &self.pat_packet {
                data.extend_from_slice(pat);
            }
            if let Some(pmt) = &self.pmt_packet {
                data.extend_from_slice(pmt);
            }
        }
        data.extend_from_slice(&self.current_packets);
        let chunk = Arc::new(TsChunk {
            data,
            keyframe_start: is_key,
        });
        send_chunk(sinks, &chunk);
        self.au_started = false;
        self.current_packets.clear();
        self.current_scan.clear();
    }
}

fn send_chunk(sinks: &Arc<Mutex<HashMap<u64, SinkEntry>>>, chunk: &Arc<TsChunk>) {
    let mut map = sinks.lock().unwrap();
    map.retain(|_, sink| {
        if sink.awaiting_keyframe && !chunk.keyframe_start {
            return true;
        }
        sink.metrics.queued.fetch_add(1, Ordering::Relaxed);
        match sink.tx.try_send(chunk.clone()) {
            Ok(()) => {
                sink.progress.fetch_add(1, Ordering::Relaxed);
                if chunk.keyframe_start {
                    sink.awaiting_keyframe = false;
                    sink.started.store(true, Ordering::Relaxed);
                }
                true
            }
            Err(TrySendError::Full(_)) => {
                sink.metrics.queued.fetch_sub(1, Ordering::Relaxed);
                sink.metrics.dropped.fetch_add(1, Ordering::Relaxed);
                sink.awaiting_keyframe = true;
                sink.resync.store(true, Ordering::SeqCst);
                true
            }
            Err(TrySendError::Disconnected(_)) => {
                sink.metrics.queued.fetch_sub(1, Ordering::Relaxed);
                false
            }
        }
    });
}

fn encoder_reader_loop(
    mut stdout: ChildStdout,
    sinks: Arc<Mutex<HashMap<u64, SinkEntry>>>,
    is_hevc: bool,
) {
    let mut parser = TsParser::new(is_hevc);
    let mut pending: Vec<u8> = Vec::new();
    let mut buf = [0u8; 32768];
    loop {
        let n = match stdout.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        pending.extend_from_slice(&buf[..n]);
        let mut offset = 0;
        while pending.len() - offset >= 188 {
            if pending[offset] != 0x47 {
                if let Some(pos) = pending[offset..].iter().position(|&b| b == 0x47) {
                    offset += pos;
                    if pending.len() - offset < 188 {
                        break;
                    }
                } else {
                    offset = pending.len();
                    break;
                }
            }
            let packet: [u8; 188] = pending[offset..offset + 188].try_into().unwrap();
            parser.push_packet(&packet, &sinks);
            offset += 188;
        }
        if offset > 0 {
            pending.drain(..offset);
        }
    }
    parser.flush_au(&sinks);
    sinks.lock().unwrap().clear();
}

fn encoder_args(spec: &VideoSpec) -> Vec<String> {
    let codec = EncoderCodec::from_id(&spec.codec);
    let resolved = spec.encoder.resolved(codec, EncoderOutput::Streaming);
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pixel_format".into(),
        pixel_format_name(spec.conversion().format).into(),
        "-video_size".into(),
        format!("{}x{}", spec.out_w, spec.out_h),
        "-framerate".into(),
        spec.fps.to_string(),
    ];
    append_color_metadata_args(&mut args, resolved.color_space, resolved.color_range);
    args.extend(["-i".into(), "pipe:0".into()]);
    append_video_codec_args(
        &mut args,
        CodecArgs {
            codec: &spec.codec,
            recording: false,
            fps: spec.fps,
            keyframe_seconds: spec.keyframe_seconds,
            bitrate_kbps: spec.bitrate_kbps,
            cq: 0,
            encoder: &spec.encoder,
        },
    );
    args.extend([
        "-an".into(),
        "-muxdelay".into(),
        "0".into(),
        "-muxpreload".into(),
        "0".into(),
        "-flush_packets".into(),
        "1".into(),
        "-f".into(),
        "mpegts".into(),
        "pipe:1".into(),
    ]);
    args
}

pub struct SharedVideoEncoder {
    spec: VideoSpec,
    video_tx: Option<SyncSender<Arc<VideoFrame>>>,
    frame_accumulator: f64,
    sinks: Arc<Mutex<HashMap<u64, SinkEntry>>>,
    writer_thread: Option<JoinHandle<()>>,
    reader_thread: Option<JoinHandle<()>>,
    child: Child,
}

impl SharedVideoEncoder {
    pub fn new(spec: VideoSpec) -> Result<Self, String> {
        let args = encoder_args(&spec);
        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("Failed to start ffmpeg: {e}"))?;
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("ffmpeg exited immediately with status {status}"));
        }
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Encoder stdin missing".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Encoder stdout missing".to_string())?;
        let (video_tx, video_rx) = sync_channel::<Arc<VideoFrame>>(2);
        let writer_thread = thread::Builder::new()
            .name("camerino-encoder-video".into())
            .spawn(move || {
                while let Ok(frame) = video_rx.recv() {
                    if stdin.write_all(frame.data()).is_err() {
                        break;
                    }
                }
                let _ = stdin.flush();
            })
            .map_err(|e| format!("thread spawn failed: {e}"))?;
        let sinks = Arc::new(Mutex::new(HashMap::new()));
        let reader_sinks = sinks.clone();
        let is_hevc = spec.is_hevc();
        let reader_thread = thread::Builder::new()
            .name("camerino-encoder-fanout".into())
            .spawn(move || encoder_reader_loop(stdout, reader_sinks, is_hevc))
            .map_err(|e| format!("thread spawn failed: {e}"))?;
        Ok(Self {
            spec,
            video_tx: Some(video_tx),
            frame_accumulator: 0.0,
            sinks,
            writer_thread: Some(writer_thread),
            reader_thread: Some(reader_thread),
            child,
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

    fn attach_sink(&self, id: u64, client: TsSinkClient) {
        let mut map = self.sinks.lock().unwrap();
        map.insert(
            id,
            SinkEntry {
                tx: client.tx,
                resync: client.resync,
                started: client.started,
                progress: client.progress,
                metrics: client.metrics,
                awaiting_keyframe: true,
            },
        );
    }

    fn detach_sink(&self, id: u64) {
        self.sinks.lock().unwrap().remove(&id);
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    pub fn finish(&mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.video_tx.take();
        if let Some(handle) = self.writer_thread.take() {
            let _ = handle.join();
        }
        wait_child_exit(&mut self.child, Duration::from_secs(5));
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
        self.sinks.lock().unwrap().clear();
    }
}

impl Drop for SharedVideoEncoder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn wait_child_exit(child: &mut Child, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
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
    ts_writer: Option<TsSinkWriter>,
    rtmp: RtmpPump,
    threads: Vec<JoinHandle<()>>,
    child: Child,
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

    /// Returns an error when the ffmpeg process exited, the RTMP connection
    /// failed, or the video pipe stalled for longer than `stall_timeout`.
    pub fn check_health(&mut self, now: Instant, stall_timeout: Duration) -> Result<(), String> {
        if let Some(reason) = self.rtmp.error() {
            return Err(reason);
        }
        match self.child.try_wait() {
            Ok(Some(status)) => return Err(format!("ffmpeg exited with status {status}")),
            Err(e) => return Err(format!("ffmpeg wait failed: {e}")),
            Ok(None) => {}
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
        self.stop_impl(encoder, false);
    }

    /// Stops a failed or stalled sink, killing ffmpeg first so blocked pipe
    /// writers can unwind.
    pub fn abort(mut self, encoder: &SharedVideoEncoder) {
        self.stop_impl(encoder, true);
    }

    fn stop_impl(&mut self, encoder: &SharedVideoEncoder, kill_first: bool) {
        encoder.detach_sink(self.sink_id);
        self.audio_txs.clear();
        self.rtmp.shutdown();
        if kill_first {
            let _ = self.child.kill();
        }
        if let Some(writer) = self.ts_writer.take() {
            writer.join();
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        wait_child_exit(&mut self.child, Duration::from_secs(5));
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
    // The TS input starts on a keyframe, so skip ffmpeg's large probe window to keep the sink live.
    let args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-analyzeduration".into(),
        "0".into(),
        "-probesize".into(),
        "32".into(),
        "-f".into(),
        "mpegts".into(),
        "-i".into(),
        "pipe:0".into(),
        "-analyzeduration".into(),
        "0".into(),
        "-probesize".into(),
        "32".into(),
        "-f".into(),
        "f32le".into(),
        "-ar".into(),
        "48000".into(),
        "-ac".into(),
        "2".into(),
        "-i".into(),
        "pipe:3".into(),
        "-map".into(),
        "0:v:0".into(),
        "-c:v".into(),
        "copy".into(),
        "-map".into(),
        "1:a:0".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        format!("{}k", stream.audio_bitrate_kbps),
        "-ar".into(),
        "48000".into(),
        "-ac".into(),
        "2".into(),
        "-flush_packets".into(),
        "1".into(),
        "-f".into(),
        "flv".into(),
        "-flvflags".into(),
        "no_duration_filesize".into(),
        "pipe:1".into(),
    ];
    let (mut child, stdin, stdout, write_ends) = spawn_ffmpeg(&args, 1, true)?;
    let stdin = stdin.ok_or_else(|| "Stream video pipe missing".to_string())?;
    let flv_stdout = stdout.ok_or_else(|| "Stream FLV pipe missing".to_string())?;
    let shared = Arc::new(RtmpShared::new(stream_key.trim().to_string()));
    let rtmp = match rtmp::spawn_flv_rtmp_pump(target, flv_stdout, shared, tls_database.cloned()) {
        Ok(pump) => pump,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("thread spawn failed: {e}"));
        }
    };
    let (client, writer) = spawn_ts_sink(stdin)?;
    let gate = client.started.clone();
    let started = client.started.clone();
    let progress = SinkProgress::new(client.progress.clone(), Instant::now());
    let metrics = client.metrics.clone();
    encoder.attach_sink(sink_id, client);
    let mut threads = Vec::new();
    let mut audio_txs = Vec::new();
    for (idx, mut file) in write_ends.into_iter().enumerate() {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        audio_txs.push(tx);
        let gate = gate.clone();
        threads.push(
            thread::Builder::new()
                .name(format!("camerino-stream-audio-{idx}"))
                .spawn(move || {
                    while let Ok(block) = rx.recv() {
                        if !gate.load(Ordering::Relaxed) {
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
    Ok(StreamSinkHandle {
        sink_id,
        audio_txs,
        started,
        progress,
        metrics,
        ts_writer: Some(writer),
        rtmp,
        threads,
        child,
    })
}

pub struct SharedRecordingSink {
    pub path: PathBuf,
    pub audio_txs: Vec<Sender<Vec<f32>>>,
    sink_id: u64,
    ts_writer: Option<TsSinkWriter>,
    threads: Vec<JoinHandle<()>>,
    child: Child,
}

impl SharedRecordingSink {
    pub fn stop(mut self, encoder: &SharedVideoEncoder) {
        encoder.detach_sink(self.sink_id);
        self.audio_txs.clear();
        if let Some(writer) = self.ts_writer.take() {
            writer.join();
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        wait_child_exit(&mut self.child, Duration::from_secs(5));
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

    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-analyzeduration".into(),
        "0".into(),
        "-probesize".into(),
        "32".into(),
        "-f".into(),
        "mpegts".into(),
        "-i".into(),
        "pipe:0".into(),
    ];
    for i in 0..audio_inputs {
        args.extend([
            "-analyzeduration".into(),
            "0".into(),
            "-probesize".into(),
            "32".into(),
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
    args.extend(["-map".into(), "0:v:0".into(), "-c:v".into(), "copy".into()]);
    if encoder.spec().is_hevc() {
        args.extend(["-tag:v".into(), "hvc1".into()]);
    }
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

    let (mut child, stdin, _stdout, write_ends) = spawn_ffmpeg(&args, audio_inputs, false)?;
    if let Ok(Some(status)) = child.try_wait() {
        return Err(format!("ffmpeg exited immediately with status {status}"));
    }
    let stdin = stdin.ok_or_else(|| "Recording video pipe missing".to_string())?;
    let (client, writer) = spawn_ts_sink(stdin)?;
    let gate = client.started.clone();
    encoder.attach_sink(sink_id, client);
    let mut threads = Vec::new();
    let mut audio_txs = Vec::new();
    for (idx, mut file) in write_ends.into_iter().enumerate() {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        audio_txs.push(tx);
        let gate = gate.clone();
        threads.push(
            thread::Builder::new()
                .name(format!("camerino-shared-rec-audio-{idx}"))
                .spawn(move || {
                    while let Ok(block) = rx.recv() {
                        if !gate.load(Ordering::Relaxed) {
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
    Ok(SharedRecordingSink {
        path,
        audio_txs,
        sink_id,
        ts_writer: Some(writer),
        threads,
        child,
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

    let (mut child, stdin, _stdout, write_ends) = spawn_ffmpeg(&args, audio_inputs, false)?;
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
    fn encoder_args_feed_yuv_at_output_resolution_with_color_tags() {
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
        let args = encoder_args(&spec);
        assert_eq!(arg_value(&args, "-f"), Some("rawvideo"));
        assert_eq!(arg_value(&args, "-pixel_format"), Some("nv12"));
        assert_eq!(arg_value(&args, "-video_size"), Some("1280x720"));
        assert!(!args.iter().any(|a| a == "-vf"));
        assert!(!args.iter().any(|a| a == "-pix_fmt"));
        assert_eq!(arg_value(&args, "-colorspace"), Some("bt709"));
        assert_eq!(arg_value(&args, "-color_primaries"), Some("bt709"));
        assert_eq!(arg_value(&args, "-color_trc"), Some("bt709"));
        assert_eq!(arg_value(&args, "-color_range"), Some("tv"));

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
        let args = encoder_args(&spec);
        assert_eq!(arg_value(&args, "-pixel_format"), Some("yuv420p"));
        assert_eq!(arg_value(&args, "-colorspace"), Some("smpte170m"));
        assert_eq!(arg_value(&args, "-color_primaries"), Some("smpte170m"));
        assert_eq!(arg_value(&args, "-color_trc"), Some("smpte170m"));
        assert_eq!(arg_value(&args, "-color_range"), Some("pc"));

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
        let pid = sink.child.id();
        for i in 0..60 {
            encoder.send_video(frame.clone());
            let _ = sink.audio_txs[0].send(audio.clone());
            if i == 5 {
                let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
                let cmdline = String::from_utf8_lossy(&cmdline);
                assert!(!cmdline.contains(key), "stream key leaked in ffmpeg argv");
                assert!(
                    !cmdline.contains("rtmp://"),
                    "RTMP URL leaked in ffmpeg argv"
                );
            }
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
        assert!(record
            .script
            .iter()
            .any(|payload| payload.windows(13).any(|w| w == b"@setDataFrame")
                && payload.windows(10).any(|w| w == b"onMetaData")));
        assert!(record.ping_requests > 0);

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
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(&out_path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let audio_streams = text.lines().filter(|line| line.trim() == "audio").count();
        let _ = fs::remove_dir_all(&dir);
        assert!(frames > 0, "reconstructed FLV has no video frames");
        assert_eq!(audio_streams, 1, "expected one audio stream: {text}");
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
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(video_streams, 1, "expected one video stream: {text}");
        assert_eq!(audio_streams, 3, "expected mixed + 2 track streams: {text}");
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
            }),
            "replacement stream sink received no video"
        );
        second.stop(&encoder);
        encoder.stop();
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
    fn stream_sink_health_reports_ffmpeg_exit() {
        let server = FakeRtmpServer::start(ServerMode::Normal);
        let profile = stream_test_profile(server.url("app"));
        let encoder = SharedVideoEncoder::new(VideoSpec::for_stream(&profile)).unwrap();
        let mut sink = spawn_stream_sink(&profile, "key", &encoder, 7).unwrap();
        sink.child.kill().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match sink.check_health(Instant::now(), Duration::from_secs(10)) {
                Err(_) => break,
                Ok(()) => {
                    assert!(Instant::now() < deadline, "sink exit was not detected");
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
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
}
