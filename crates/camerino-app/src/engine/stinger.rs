use crate::engine::media::{probe_duration_ms, MediaFrame};
use camerino_audio::filter::BLOCK_SAMPLES;
use camerino_audio::mixer::AudioRing;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

struct SharedFrame {
    frame: Option<MediaFrame>,
    generation: u64,
}

fn kill_child(slot: &Arc<Mutex<Option<Child>>>) {
    let mut guard = slot.lock().unwrap();
    if let Some(child) = guard.as_mut() {
        let _ = child.kill();
    }
}

pub struct StingerRuntime {
    pub duration_ms: u64,
    pub transition_point_ms: u64,
    pub uploaded_generation: u64,
    latest: Arc<Mutex<SharedFrame>>,
    stop: Arc<AtomicBool>,
    video_child: Arc<Mutex<Option<Child>>>,
    audio_child: Arc<Mutex<Option<Child>>>,
    video_thread: Option<JoinHandle<()>>,
    audio_thread: Option<JoinHandle<()>>,
}

impl StingerRuntime {
    pub fn new(
        path: String,
        width: u32,
        height: u32,
        transition_point_ms: u64,
        with_audio: bool,
        audio_ring: Option<Arc<AudioRing>>,
    ) -> Result<Self, String> {
        if path.is_empty() {
            return Err("No stinger file configured".to_string());
        }
        if !std::path::Path::new(&path).exists() {
            return Err(format!("Stinger file not found: {path}"));
        }
        let width = width.max(2);
        let height = height.max(2);
        let video_duration = probe_duration_ms(&path).unwrap_or(transition_point_ms + 1000);
        let duration_ms = video_duration.max(1);
        let transition_point_ms = transition_point_ms.min(duration_ms);

        let latest = Arc::new(Mutex::new(SharedFrame {
            frame: None,
            generation: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let video_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let audio_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let video_thread = {
            let path = path.clone();
            let latest = latest.clone();
            let stop = stop.clone();
            let slot = video_child.clone();
            thread::Builder::new()
                .name("camerino-stinger-video".into())
                .spawn(move || {
                    let frame_size = width as usize * height as usize * 4;
                    let mut child = match Command::new("ffmpeg")
                        .args([
                            "-hide_banner",
                            "-loglevel",
                            "error",
                            "-re",
                            "-i",
                            &path,
                            "-an",
                            "-vf",
                            &format!("scale={width}:{height}:flags=bicubic"),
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
                        Err(_) => return,
                    };
                    let mut stdout = match child.stdout.take() {
                        Some(s) => s,
                        None => return,
                    };
                    *slot.lock().unwrap() = Some(child);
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
                            bgra: false,
                        });
                    }
                    let taken = slot.lock().unwrap().take();
                    if let Some(mut c) = taken {
                        let _ = c.wait();
                    }
                })
                .ok()
        };

        let audio_thread = if with_audio {
            audio_ring.and_then(|ring| {
                let path = path.clone();
                let stop = stop.clone();
                let slot = audio_child.clone();
                thread::Builder::new()
                    .name("camerino-stinger-audio".into())
                    .spawn(move || {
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
                            Err(_) => return,
                        };
                        let mut stdout = match child.stdout.take() {
                            Some(s) => s,
                            None => return,
                        };
                        *slot.lock().unwrap() = Some(child);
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
                        let taken = slot.lock().unwrap().take();
                        if let Some(mut c) = taken {
                            let _ = c.wait();
                        }
                    })
                    .ok()
            })
        } else {
            None
        };

        Ok(Self {
            duration_ms,
            transition_point_ms,
            uploaded_generation: 0,
            latest,
            stop,
            video_child,
            audio_child,
            video_thread,
            audio_thread,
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

    pub fn stop(&mut self) {
        if self.stop.swap(true, Ordering::SeqCst) {
            return;
        }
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

impl Drop for StingerRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}
