use crate::audio::filter::BLOCK_SAMPLES;
use crate::audio::mixer::AudioRing;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

pub struct MediaFrame {
    pub data: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub generation: u64,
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
    video_child: Arc<Mutex<Option<Child>>>,
    audio_child: Arc<Mutex<Option<Child>>>,
    video_thread: Option<JoinHandle<()>>,
    audio_thread: Option<JoinHandle<()>>,
    pub uploaded_generation: u64,
}

impl MediaRuntime {
    pub fn new(
        source_id: String,
        path: String,
        loop_playback: bool,
        audio_ring: Option<Arc<AudioRing>>,
    ) -> Result<Self, String> {
        if path.is_empty() {
            return Err("No media file selected".to_string());
        }
        if !std::path::Path::new(&path).exists() {
            return Err(format!("Media file not found: {path}"));
        }
        let (width, height) = probe_video_size(&path).unwrap_or((1280, 720));
        let latest = Arc::new(Mutex::new(SharedFrame {
            frame: None,
            generation: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let restart_video = Arc::new(AtomicBool::new(false));
        let restart_audio = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let video_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let audio_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let video_thread = {
            let path = path.clone();
            let latest = latest.clone();
            let stop = stop.clone();
            let paused_v = paused.clone();
            let restart = restart_video.clone();
            let child_slot = video_child.clone();
            Some(
                thread::Builder::new()
                    .name(format!("camerino-media-video-{source_id}"))
                    .spawn(move || {
                        let frame_size = width as usize * height as usize * 4;
                        while !stop.load(Ordering::SeqCst) {
                            let mut child = match Command::new("ffmpeg")
                                .args([
                                    "-hide_banner",
                                    "-loglevel",
                                    "error",
                                    "-re",
                                    "-i",
                                    &path,
                                    "-an",
                                    "-f",
                                    "rawvideo",
                                    "-pix_fmt",
                                    "rgba",
                                    "-",
                                ])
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
                            if paused_v.load(Ordering::SeqCst) {
                                signal_child(&child_slot, libc::SIGSTOP);
                            }
                            let mut buf = vec![0u8; frame_size];
                            loop {
                                if stdout.read_exact(&mut buf).is_err() {
                                    break;
                                }
                                if stop.load(Ordering::SeqCst) {
                                    break;
                                }
                                let mut shared = latest.lock().unwrap();
                                shared.generation += 1;
                                shared.frame = Some(MediaFrame {
                                    data: Arc::new(buf.clone()),
                                    width,
                                    height,
                                    generation: shared.generation,
                                });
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
                    .map_err(|e| e.to_string())?,
            )
        };

        let audio_thread = audio_ring.and_then(|ring| {
            let path = path.clone();
            let stop = stop.clone();
            let paused_a = paused.clone();
            let restart = restart_audio.clone();
            let child_slot = audio_child.clone();
            thread::Builder::new()
                .name(format!("camerino-media-audio-{source_id}"))
                .spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        let mut child = match Command::new("ffmpeg")
                            .args([
                                "-hide_banner",
                                "-loglevel",
                                "error",
                                "-re",
                                "-i",
                                &path,
                                "-vn",
                                "-f",
                                "f32le",
                                "-ar",
                                "48000",
                                "-ac",
                                "2",
                                "-",
                            ])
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
        });

        Ok(Self {
            latest,
            stop,
            restart_video,
            restart_audio,
            paused,
            video_child,
            audio_child,
            video_thread,
            audio_thread,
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
        })
    }

    pub fn is_playing(&self) -> bool {
        !self.paused.load(Ordering::SeqCst)
    }

    pub fn pause(&mut self) {
        if !self.paused.swap(true, Ordering::SeqCst) {
            signal_child(&self.video_child, libc::SIGSTOP);
            signal_child(&self.audio_child, libc::SIGSTOP);
        }
    }

    pub fn resume(&mut self) {
        if self.paused.swap(false, Ordering::SeqCst) {
            signal_child(&self.video_child, libc::SIGCONT);
            signal_child(&self.audio_child, libc::SIGCONT);
        }
    }

    pub fn restart(&mut self) {
        self.restart_video.store(true, Ordering::SeqCst);
        self.restart_audio.store(true, Ordering::SeqCst);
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
