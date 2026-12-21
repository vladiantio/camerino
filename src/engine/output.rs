use crate::config::{recording_directory, Profile, RecordingConfig};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, Sender, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type SpawnOutput = (Child, Option<ChildStdin>, Vec<File>, Vec<JoinHandle<()>>);
type VideoChannel = (SyncSender<Arc<Vec<u8>>>, Receiver<Arc<Vec<u8>>>);

#[derive(Clone, Debug)]
pub enum OutputKind {
    Recording { path: PathBuf },
    Stream,
}

pub struct OutputHandle {
    pub kind: OutputKind,
    pub paused: bool,
    pub started_at: Instant,
    pub paused_total: Duration,
    pub paused_since: Option<Instant>,
    pub video_tx: Option<SyncSender<Arc<Vec<u8>>>>,
    pub audio_txs: Vec<Sender<Vec<f32>>>,
    pub paused_flag: Arc<AtomicBool>,
    pub fps: u32,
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

    pub fn send_video(&self, frame: Arc<Vec<u8>>) {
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

fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "***")
    }
}

fn pump_redacted_stderr(mut stderr: ChildStderr, secret: String) {
    let mut reader = BufReader::new(&mut stderr);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buf);
                let redacted = redact_secret(&text, &secret);
                let mut err = io::stderr().lock();
                let _ = err.write_all(redacted.as_bytes());
                let _ = err.flush();
            }
            Err(_) => break,
        }
    }
}

fn spawn_ffmpeg(
    args: &[String],
    pipe_count: usize,
    redact: Option<&str>,
) -> Result<SpawnOutput, String> {
    let mut read_ends: Vec<OwnedFd> = Vec::new();
    let mut write_ends: Vec<File> = Vec::new();
    for _ in 0..pipe_count {
        let (r, w) = make_pipe().map_err(|e| format!("pipe failed: {e}"))?;
        read_ends.push(r);
        write_ends.push(w);
    }
    let raw_fds: Vec<RawFd> = read_ends.iter().map(|fd| fd.as_raw_fd()).collect();
    let redact = redact.filter(|s| !s.is_empty()).map(|s| s.to_string());
    let mut cmd = Command::new("ffmpeg");
    cmd.args(args);
    cmd.stdin(Stdio::piped()).stdout(Stdio::null());
    if redact.is_some() {
        cmd.stderr(Stdio::piped());
    } else {
        cmd.stderr(Stdio::inherit());
    }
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
    let mut log_threads = Vec::new();
    if let (Some(secret), Some(stderr)) = (redact, child.stderr.take()) {
        let handle = thread::Builder::new()
            .name("camerino-ffmpeg-stderr".into())
            .spawn(move || pump_redacted_stderr(stderr, secret))
            .map_err(|e| format!("thread spawn failed: {e}"))?;
        log_threads.push(handle);
    }
    Ok((child, stdin, write_ends, log_threads))
}

fn append_video_codec_args(
    args: &mut Vec<String>,
    codec: &str,
    recording: bool,
    fps: u32,
    keyframe_seconds: u32,
    bitrate_kbps: u32,
    cq: u32,
) {
    let gop = fps.max(1) * keyframe_seconds.max(1);
    let codec = match codec {
        "hevc_nvenc" => "hevc_nvenc",
        "libx264" => "libx264",
        _ => "h264_nvenc",
    };
    if recording {
        match codec {
            "hevc_nvenc" => {
                args.extend(
                    [
                        "-c:v",
                        "hevc_nvenc",
                        "-preset",
                        "p4",
                        "-rc",
                        "vbr",
                        "-cq",
                        &cq.to_string(),
                        "-b:v",
                        "0",
                        "-g",
                        &gop.to_string(),
                        "-pix_fmt",
                        "yuv420p",
                        "-tag:v",
                        "hvc1",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
            "libx264" => {
                args.extend(
                    [
                        "-c:v",
                        "libx264",
                        "-preset",
                        "medium",
                        "-crf",
                        &cq.to_string(),
                        "-g",
                        &gop.to_string(),
                        "-pix_fmt",
                        "yuv420p",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
            _ => {
                args.extend(
                    [
                        "-c:v",
                        "h264_nvenc",
                        "-preset",
                        "p4",
                        "-rc",
                        "vbr",
                        "-cq",
                        &cq.to_string(),
                        "-b:v",
                        "0",
                        "-g",
                        &gop.to_string(),
                        "-pix_fmt",
                        "yuv420p",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
        }
    } else {
        let bitrate = format!("{bitrate_kbps}k");
        let maxrate = format!("{bitrate_kbps}k");
        let bufsize = format!("{}k", bitrate_kbps * 2);
        match codec {
            "hevc_nvenc" => {
                args.extend(
                    [
                        "-c:v",
                        "hevc_nvenc",
                        "-preset",
                        "p4",
                        "-rc",
                        "cbr",
                        "-b:v",
                        &bitrate,
                        "-maxrate",
                        &maxrate,
                        "-bufsize",
                        &bufsize,
                        "-g",
                        &gop.to_string(),
                        "-pix_fmt",
                        "yuv420p",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
            "libx264" => {
                args.extend(
                    [
                        "-c:v",
                        "libx264",
                        "-preset",
                        "veryfast",
                        "-b:v",
                        &bitrate,
                        "-maxrate",
                        &maxrate,
                        "-bufsize",
                        &bufsize,
                        "-g",
                        &gop.to_string(),
                        "-pix_fmt",
                        "yuv420p",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
            _ => {
                args.extend(
                    [
                        "-c:v",
                        "h264_nvenc",
                        "-preset",
                        "p4",
                        "-tune",
                        "hq",
                        "-rc",
                        "cbr",
                        "-b:v",
                        &bitrate,
                        "-maxrate",
                        &maxrate,
                        "-bufsize",
                        &bufsize,
                        "-g",
                        &gop.to_string(),
                        "-pix_fmt",
                        "yuv420p",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
            }
        }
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

pub fn start_recording(
    profile: &Profile,
    track_channels: Vec<(String, String)>, // (id, name) for optional separate tracks
) -> Result<OutputHandle, String> {
    let rec = &profile.recording;
    let canvas = &profile.canvas;
    let in_w = canvas.width.max(2);
    let in_h = canvas.height.max(2);
    let out_w = resolve_output_dimension(rec.width, in_w, MIN_OUTPUT_WIDTH);
    let out_h = resolve_output_dimension(rec.height, in_h, MIN_OUTPUT_HEIGHT);
    let fps = resolve_fps(rec.fps, canvas.fps);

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
        "warning".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pixel_format".into(),
        "rgba".into(),
        "-video_size".into(),
        format!("{in_w}x{in_h}"),
        "-framerate".into(),
        fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
    ];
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
    if out_w != in_w || out_h != in_h {
        args.extend(["-vf".into(), format!("scale={out_w}:{out_h}:flags=bicubic")]);
    }
    append_video_codec_args(
        &mut args,
        &rec.codec,
        true,
        fps,
        2,
        rec.audio_bitrate_kbps,
        rec.cq,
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

    let (mut child, stdin, write_ends, log_threads) = spawn_ffmpeg(&args, audio_inputs, None)?;
    let paused_flag = Arc::new(AtomicBool::new(false));
    let (video_tx, video_rx): VideoChannel = sync_channel(2);
    let mut threads = Vec::new();
    if let Some(mut stdin) = stdin {
        threads.push(
            thread::Builder::new()
                .name("camerino-rec-video".into())
                .spawn(move || {
                    while let Ok(frame) = video_rx.recv() {
                        if stdin.write_all(frame.as_slice()).is_err() {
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
    threads.extend(log_threads);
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
        frame_accumulator: 0.0,
        threads,
        child,
    })
}

pub fn start_stream(profile: &Profile, stream_key: &str) -> Result<OutputHandle, String> {
    let stream = &profile.stream;
    let canvas = &profile.canvas;
    let url = stream.url.trim();
    if url.is_empty() {
        return Err("Stream URL is not configured".to_string());
    }
    let key = stream_key.trim();
    let target = if key.is_empty() {
        url.to_string()
    } else {
        format!("{}/{}", url.trim_end_matches('/'), key)
    };
    let in_w = canvas.width.max(2);
    let in_h = canvas.height.max(2);
    let out_w = resolve_output_dimension(stream.width, in_w, MIN_OUTPUT_WIDTH);
    let out_h = resolve_output_dimension(stream.height, in_h, MIN_OUTPUT_HEIGHT);
    let fps = resolve_fps(stream.fps, canvas.fps);

    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pixel_format".into(),
        "rgba".into(),
        "-video_size".into(),
        format!("{in_w}x{in_h}"),
        "-framerate".into(),
        fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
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
    ];
    if out_w != in_w || out_h != in_h {
        args.extend(["-vf".into(), format!("scale={out_w}:{out_h}:flags=bicubic")]);
    }
    append_video_codec_args(
        &mut args,
        &stream.codec,
        false,
        fps,
        stream.keyframe_seconds,
        stream.bitrate_kbps,
        profile.recording.cq,
    );
    args.extend([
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
        "-f".into(),
        "flv".into(),
        "-flvflags".into(),
        "no_duration_filesize".into(),
        target,
    ]);

    let redact = if key.is_empty() { None } else { Some(key) };
    let (mut child, stdin, write_ends, log_threads) = spawn_ffmpeg(&args, 1, redact)?;
    let paused_flag = Arc::new(AtomicBool::new(false));
    let (video_tx, video_rx): VideoChannel = sync_channel(2);
    let mut threads = Vec::new();
    if let Some(mut stdin) = stdin {
        threads.push(
            thread::Builder::new()
                .name("camerino-stream-video".into())
                .spawn(move || {
                    while let Ok(frame) = video_rx.recv() {
                        if stdin.write_all(frame.as_slice()).is_err() {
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
        threads.push(
            thread::Builder::new()
                .name(format!("camerino-stream-audio-{idx}"))
                .spawn(move || {
                    while let Ok(block) = rx.recv() {
                        if write_f32_block(&mut file, &block).is_err() {
                            break;
                        }
                    }
                })
                .map_err(|e| format!("thread spawn failed: {e}"))?,
        );
    }
    threads.extend(log_threads);
    if let Ok(Some(status)) = child.try_wait() {
        return Err(format!("ffmpeg exited immediately with status {status}"));
    }
    Ok(OutputHandle {
        kind: OutputKind::Stream,
        paused: false,
        started_at: Instant::now(),
        paused_total: Duration::ZERO,
        paused_since: None,
        video_tx: Some(video_tx),
        audio_txs,
        paused_flag,
        fps,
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
    fn ffmpeg_stderr_redacts_stream_key() {
        let line = "Error opening output rtmp://host/app/super-secret-key: Connection refused";
        let redacted = redact_secret(line, "super-secret-key");
        assert!(!redacted.contains("super-secret-key"));
        assert!(redacted.contains("rtmp://host/app/***"));
        assert_eq!(redact_secret("plain line", ""), "plain line");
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
        let path = match &handle.kind {
            OutputKind::Recording { path } => path.clone(),
            _ => panic!("expected recording output"),
        };
        let frame = Arc::new(vec![128u8; 320 * 180 * 4]);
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
}
