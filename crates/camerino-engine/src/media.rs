use camerino_audio::filter::BLOCK_SAMPLES;
use camerino_audio::mixer::AudioRing;
use std::fs::OpenOptions;
use std::io::{BufWriter, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

pub struct MediaFrame {
    pub data: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub generation: u64,
    /// True when pixels are BGRA (hardware decoder output), false for RGBA.
    pub bgra: bool,
}

fn fit_decode_size(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    if width == 0
        || height == 0
        || max_width == 0
        || max_height == 0
        || (width <= max_width && height <= max_height)
    {
        return (width, height);
    }
    let scale = (max_width as f64 / width as f64).min(max_height as f64 / height as f64);
    let w = ((width as f64 * scale).round() as u32).max(2) & !1;
    let h = ((height as f64 * scale).round() as u32).max(2) & !1;
    (w, h)
}

struct LoopList {
    path: PathBuf,
}

impl Drop for LoopList {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn loop_repeat_count(duration_ms: u64) -> u64 {
    const TARGET_MS: u64 = 24 * 60 * 60 * 1000;
    const MIN_ENTRIES: u64 = 256;
    const MAX_ENTRIES: u64 = 100_000;
    let duration_ms = duration_ms.max(1);
    TARGET_MS
        .div_ceil(duration_ms)
        .clamp(MIN_ENTRIES, MAX_ENTRIES)
}

fn escape_concat_path(path: &str) -> String {
    path.replace('\'', "'\\''")
}

fn create_loop_list(path: &str, duration_ms: u64) -> std::io::Result<LoopList> {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let escaped = escape_concat_path(path);
    let repeats = loop_repeat_count(duration_ms);
    for _ in 0..8 {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let list_path = dir.join(format!(
            "camerino-media-loop-{}-{id}.txt",
            std::process::id()
        ));
        let file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&list_path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let mut writer = BufWriter::new(file);
        writeln!(writer, "ffconcat version 1.0")?;
        for _ in 0..repeats {
            writeln!(writer, "file '{escaped}'")?;
        }
        writer.flush()?;
        return Ok(LoopList { path: list_path });
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not create media loop list",
    ))
}

fn add_realtime_input(cmd: &mut Command, path: &str, loop_list: Option<&Path>) {
    if let Some(list) = loop_list {
        // The concat demuxer keeps timestamps continuous across repeated entries,
        // so ffmpeg's readrate pacing has no stall at loop boundaries (unlike
        // restarting the process or using -stream_loop with -re).
        cmd.args(["-f", "concat", "-safe", "0", "-re", "-i"]);
        cmd.arg(list);
    } else {
        cmd.args(["-re", "-i", path]);
    }
}

fn spawn_video_decoder(
    path: &str,
    loop_list: Option<&Path>,
    hardware: bool,
    decoder_size: (u32, u32),
    native_size: (u32, u32),
) -> std::io::Result<Child> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    if hardware {
        cmd.args(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]);
    }
    add_realtime_input(&mut cmd, path, loop_list);
    cmd.arg("-an");
    if hardware {
        let (w, h) = decoder_size;
        let filter = if (w, h) != native_size {
            format!("scale_cuda=w={w}:h={h}:format=bgra:interp_algo=bicubic,hwdownload,format=bgra")
        } else {
            "scale_cuda=format=bgra,hwdownload,format=bgra".to_string()
        };
        cmd.args(["-vf", &filter, "-f", "rawvideo", "-pix_fmt", "bgra", "-"]);
    } else {
        cmd.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

struct SharedFrame {
    frame: Option<MediaFrame>,
    generation: u64,
}

pub fn probe_video_size(path: &str) -> Option<(u32, u32)> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=s=x:p=0",
            path,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?.trim();
    let (w, h) = line.split_once('x')?;
    let w: u32 = w.trim().parse().ok()?;
    let h: u32 = h.trim().parse().ok()?;
    if w == 0 || h == 0 {
        None
    } else {
        Some((w, h))
    }
}

pub fn probe_duration_ms(path: &str) -> Option<u64> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
            path,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let secs: f64 = text.trim().parse().ok()?;
    if secs.is_finite() && secs > 0.0 {
        Some((secs * 1000.0) as u64)
    } else {
        None
    }
}

fn probe_has_audio(path: &str) -> bool {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=index",
            "-of",
            "csv=p=0",
            path,
        ])
        .output();
    match output {
        Ok(o) if o.status.success() => !o.stdout.is_empty(),
        _ => true,
    }
}

fn signal_child(slot: &Arc<Mutex<Option<Child>>>, sig: i32) {
    let guard = slot.lock().unwrap();
    if let Some(child) = guard.as_ref() {
        unsafe {
            libc::kill(child.id() as i32, sig);
        }
    }
}

fn kill_child(slot: &Arc<Mutex<Option<Child>>>) {
    let mut guard = slot.lock().unwrap();
    if let Some(child) = guard.as_mut() {
        let _ = child.kill();
    }
}

pub struct MediaRuntime {
    latest: Arc<Mutex<SharedFrame>>,
    stop: Arc<AtomicBool>,
    restart_video: Arc<AtomicBool>,
    restart_audio: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pause_after_first_frame: Arc<AtomicBool>,
    video_child: Arc<Mutex<Option<Child>>>,
    audio_child: Arc<Mutex<Option<Child>>>,
    video_thread: Option<JoinHandle<()>>,
    audio_thread: Option<JoinHandle<()>>,
    _loop_list: Option<LoopList>,
    pub uploaded_generation: u64,
}

impl MediaRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source_id: String,
        path: String,
        loop_playback: bool,
        audio_ring: Option<Arc<AudioRing>>,
        max_width: u32,
        max_height: u32,
        start_paused: bool,
    ) -> Result<Self, String> {
        if path.is_empty() {
            return Err("No media file selected".to_string());
        }
        if !std::path::Path::new(&path).exists() {
            return Err(format!("Media file not found: {path}"));
        }
        let (width, height) = probe_video_size(&path).unwrap_or((1280, 720));
        let decode_size = fit_decode_size(width, height, max_width, max_height);
        let loop_list = if loop_playback {
            let duration_ms = probe_duration_ms(&path).unwrap_or(10_000);
            create_loop_list(&path, duration_ms).ok()
        } else {
            None
        };
        let loop_file = loop_list.as_ref().map(|list| list.path.clone());
        let latest = Arc::new(Mutex::new(SharedFrame {
            frame: None,
            generation: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let restart_video = Arc::new(AtomicBool::new(false));
        let restart_audio = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(start_paused));
        let pause_after_first_frame = Arc::new(AtomicBool::new(start_paused));
        let video_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let audio_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let video_thread = {
            let path = path.clone();
            let loop_file = loop_file.clone();
            let latest = latest.clone();
            let stop = stop.clone();
            let paused_v = paused.clone();
            let pause_after_first_v = pause_after_first_frame.clone();
            let restart = restart_video.clone();
            let child_slot = video_child.clone();
            Some(
                thread::Builder::new()
                    .name(format!("camerino-media-video-{source_id}"))
                    .spawn(move || {
                        let mut buf = Vec::new();
                        let mut hardware = std::path::Path::new("/dev/nvidia0").exists();
                        while !stop.load(Ordering::SeqCst) {
                            let mut child = match spawn_video_decoder(
                                &path,
                                loop_file.as_deref(),
                                hardware,
                                decode_size,
                                (width, height),
                            ) {
                                Ok(c) => c,
                                Err(_) => {
                                    if hardware {
                                        hardware = false;
                                        continue;
                                    }
                                    break;
                                }
                            };
                            let mut stdout = match child.stdout.take() {
                                Some(s) => s,
                                None => break,
                            };
                            *child_slot.lock().unwrap() = Some(child);
                            if paused_v.load(Ordering::SeqCst)
                                && !pause_after_first_v.load(Ordering::SeqCst)
                            {
                                signal_child(&child_slot, libc::SIGSTOP);
                            }
                            let (frame_w, frame_h) = if hardware {
                                decode_size
                            } else {
                                (width, height)
                            };
                            let frame_size = frame_w as usize * frame_h as usize * 4;
                            if buf.len() != frame_size {
                                buf = vec![0u8; frame_size];
                            }
                            let mut frames_read = 0u64;
                            loop {
                                if stdout.read_exact(&mut buf).is_err() {
                                    break;
                                }
                                if stop.load(Ordering::SeqCst) {
                                    break;
                                }
                                frames_read += 1;
                                let generation;
                                let old_frame;
                                {
                                    let mut shared = latest.lock().unwrap();
                                    shared.generation += 1;
                                    generation = shared.generation;
                                    old_frame = shared.frame.replace(MediaFrame {
                                        data: Arc::new(buf),
                                        width: frame_w,
                                        height: frame_h,
                                        generation,
                                        bgra: hardware,
                                    });
                                }
                                buf = match old_frame {
                                    Some(old) => match Arc::try_unwrap(old.data) {
                                        Ok(recycled) => recycled,
                                        Err(_) => vec![0u8; frame_size],
                                    },
                                    None => vec![0u8; frame_size],
                                };
                                if pause_after_first_v.swap(false, Ordering::SeqCst) {
                                    signal_child(&child_slot, libc::SIGSTOP);
                                }
                            }
                            let taken = child_slot.lock().unwrap().take();
                            let status = match taken {
                                Some(mut c) => c.wait().ok(),
                                None => None,
                            };
                            let was_restart = restart.swap(false, Ordering::SeqCst);
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            if hardware
                                && frames_read == 0
                                && !was_restart
                                && !status.map(|s| s.success()).unwrap_or(false)
                            {
                                // Hardware decode is unavailable for this file; fall back
                                // to the software decoder for the rest of the runtime.
                                hardware = false;
                                continue;
                            }
                            if !loop_playback && !was_restart {
                                break;
                            }
                        }
                    })
                    .map_err(|e| e.to_string())?,
            )
        };

        let audio_thread = if probe_has_audio(&path) {
            audio_ring.and_then(|ring| {
                let path = path.clone();
                let loop_file = loop_file.clone();
                let stop = stop.clone();
                let paused_a = paused.clone();
                let restart = restart_audio.clone();
                let child_slot = audio_child.clone();
                thread::Builder::new()
                    .name(format!("camerino-media-audio-{source_id}"))
                    .spawn(move || {
                        while !stop.load(Ordering::SeqCst) {
                            let mut cmd = Command::new("ffmpeg");
                            cmd.args(["-hide_banner", "-loglevel", "error"]);
                            add_realtime_input(&mut cmd, &path, loop_file.as_deref());
                            cmd.args(["-vn", "-f", "f32le", "-ar", "48000", "-ac", "2", "-"]);
                            let mut child = match cmd
                                .stdin(Stdio::null())
                                .stdout(Stdio::piped())
                                .stderr(Stdio::null())
                                .spawn()
                            {
                                Ok(c) => c,
                                Err(_) => break,
                            };
                            let mut stdout = match child.stdout.take() {
                                Some(s) => s,
                                None => break,
                            };
                            *child_slot.lock().unwrap() = Some(child);
                            if paused_a.load(Ordering::SeqCst) {
                                signal_child(&child_slot, libc::SIGSTOP);
                            }
                            let mut block = [0.0f32; BLOCK_SAMPLES];
                            loop {
                                let bytes = unsafe {
                                    std::slice::from_raw_parts_mut(
                                        block.as_mut_ptr() as *mut u8,
                                        BLOCK_SAMPLES * 4,
                                    )
                                };
                                if stdout.read_exact(bytes).is_err() {
                                    break;
                                }
                                if stop.load(Ordering::SeqCst) {
                                    break;
                                }
                                ring.push(&block);
                            }
                            let taken = child_slot.lock().unwrap().take();
                            if let Some(mut c) = taken {
                                let _ = c.wait();
                            }
                            let was_restart = restart.swap(false, Ordering::SeqCst);
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            if !loop_playback && !was_restart {
                                break;
                            }
                        }
                    })
                    .ok()
            })
        } else {
            None
        };

        Ok(Self {
            latest,
            stop,
            restart_video,
            restart_audio,
            paused,
            pause_after_first_frame,
            video_child,
            audio_child,
            video_thread,
            audio_thread,
            _loop_list: loop_list,
            uploaded_generation: 0,
        })
    }

    pub fn latest_frame(&self) -> Option<MediaFrame> {
        let shared = self.latest.lock().unwrap();
        shared.frame.as_ref().map(|f| MediaFrame {
            data: f.data.clone(),
            width: f.width,
            height: f.height,
            generation: f.generation,
            bgra: f.bgra,
        })
    }

    pub fn latest_generation(&self) -> u64 {
        let shared = self.latest.lock().unwrap();
        shared.generation
    }

    pub fn is_playing(&self) -> bool {
        !self.paused.load(Ordering::SeqCst)
    }

    pub fn pause(&mut self) {
        self.pause_after_first_frame.store(false, Ordering::SeqCst);
        if !self.paused.swap(true, Ordering::SeqCst) {
            signal_child(&self.video_child, libc::SIGSTOP);
            signal_child(&self.audio_child, libc::SIGSTOP);
        }
    }

    pub fn resume(&mut self) {
        self.pause_after_first_frame.store(false, Ordering::SeqCst);
        if self.paused.swap(false, Ordering::SeqCst) {
            signal_child(&self.video_child, libc::SIGCONT);
            signal_child(&self.audio_child, libc::SIGCONT);
        }
    }

    pub fn restart(&mut self) {
        self.restart_video.store(true, Ordering::SeqCst);
        self.restart_audio.store(true, Ordering::SeqCst);
        self.pause_after_first_frame.store(false, Ordering::SeqCst);
        kill_child(&self.video_child);
        kill_child(&self.audio_child);
        self.paused.store(false, Ordering::SeqCst);
    }

    pub fn stop(&mut self) {
        if self.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        signal_child(&self.video_child, libc::SIGCONT);
        signal_child(&self.audio_child, libc::SIGCONT);
        kill_child(&self.video_child);
        kill_child(&self.audio_child);
        if let Some(h) = self.video_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.audio_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MediaRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::{escape_concat_path, fit_decode_size, loop_repeat_count};

    #[test]
    fn decode_size_caps_to_canvas_and_preserves_aspect() {
        assert_eq!(fit_decode_size(2560, 1440, 1920, 1080), (1920, 1080));
        assert_eq!(fit_decode_size(3840, 2160, 1920, 1080), (1920, 1080));
        assert_eq!(fit_decode_size(1080, 1920, 1920, 1080), (608, 1080));
        assert_eq!(fit_decode_size(1280, 720, 1920, 1080), (1280, 720));
        assert_eq!(fit_decode_size(4096, 2160, 1920, 1080), (1920, 1012));
    }

    #[test]
    fn start_paused_decodes_first_frame_then_resumes_on_demand() {
        use super::MediaRuntime;
        use camerino_audio::filter::BLOCK_SAMPLES;
        use camerino_audio::mixer::AudioRing;
        use std::process::Command;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let dir =
            std::env::temp_dir().join(format!("camerino-media-paused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=64x64:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000",
                "-t",
                "2",
                "-c:v",
                "mpeg4",
                "-q:v",
                "5",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&path)
            .status();
        if !status.map(|s| s.success()).unwrap_or(false) {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let ring = Arc::new(AudioRing::new(48_000));
        let mut media = MediaRuntime::new(
            "src".to_string(),
            path.to_string_lossy().into_owned(),
            true,
            Some(ring.clone()),
            64,
            64,
            true,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while media.latest_generation() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(media.latest_generation() > 0, "first frame should decode");
        let first_frame = media.latest_generation();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            media.latest_generation(),
            first_frame,
            "video should pause after the first frame"
        );
        assert!(!media.is_playing());
        let mut block = [0.0f32; BLOCK_SAMPLES];
        ring.pop_block(&mut block);
        assert!(
            block.iter().all(|sample| *sample == 0.0),
            "started-paused audio must stay silent"
        );

        media.resume();
        assert!(media.is_playing());
        let deadline = Instant::now() + Duration::from_secs(5);
        while media.latest_generation() == first_frame && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(media.latest_generation() > first_frame);
        media.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loop_list_covers_a_day_and_escapes_quotes() {
        assert_eq!(loop_repeat_count(10_000), 8640);
        assert_eq!(loop_repeat_count(1), 100_000);
        assert_eq!(loop_repeat_count(10_000_000), 256);
        assert_eq!(
            escape_concat_path("/tmp/it's a clip.mp4"),
            "/tmp/it'\\''s a clip.mp4"
        );
    }
}
