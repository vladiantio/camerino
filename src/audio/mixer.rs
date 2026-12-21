use crate::audio::devices;
use crate::audio::filter::{ChannelDsp, BLOCK_FRAMES, BLOCK_SAMPLES, SAMPLE_RATE};
use crate::audio::pulse::{PulsePlayer, PulseRecorder};
use crate::config::{AudioChannelKind, FilterConfig, Profile};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const BROWSER_SINK: &str = "camerino_browser";
pub const BROWSER_MONITOR_SOURCE: &str = "camerino_browser.monitor";

pub struct AudioRing {
    inner: Mutex<RingInner>,
}

struct RingInner {
    data: VecDeque<f32>,
    capacity_frames: usize,
}

impl AudioRing {
    pub fn new(capacity_frames: usize) -> Self {
        Self {
            inner: Mutex::new(RingInner {
                data: VecDeque::with_capacity(capacity_frames * 2),
                capacity_frames,
            }),
        }
    }

    pub fn push(&self, samples: &[f32]) {
        let mut inner = self.inner.lock().unwrap();
        let cap_samples = inner.capacity_frames * 2;
        let frames = samples.len() / 2;
        for i in 0..frames {
            inner.data.push_back(samples[i * 2]);
            inner.data.push_back(samples[i * 2 + 1]);
        }
        while inner.data.len() > cap_samples {
            inner.data.pop_front();
            inner.data.pop_front();
        }
    }

    pub fn pop_block(&self, out: &mut [f32; BLOCK_SAMPLES]) {
        let mut inner = self.inner.lock().unwrap();
        for i in 0..BLOCK_FRAMES {
            if inner.data.len() >= 2 {
                out[i * 2] = inner.data.pop_front().unwrap_or(0.0);
                out[i * 2 + 1] = inner.data.pop_front().unwrap_or(0.0);
            } else {
                out[i * 2] = 0.0;
                out[i * 2 + 1] = 0.0;
            }
        }
    }
}

#[derive(Clone)]
pub struct MixerChannel {
    pub id: String,
    pub volume: f32,
    pub muted: bool,
    pub monitor: bool,
    pub filters: Vec<FilterConfig>,
    pub ring: Arc<AudioRing>,
}

pub struct MixerState {
    pub channels: Vec<MixerChannel>,
    pub master_volume: f32,
    pub master_muted: bool,
}

pub struct OutputAudioSink {
    pub id: u64,
    pub mixed: Sender<Vec<f32>>,
    pub tracks: Vec<(String, Sender<Vec<f32>>)>,
}

#[derive(Default, Clone)]
pub struct PeakState {
    pub channels: HashMap<String, f32>,
    pub master: f32,
}

pub struct MixerShared {
    pub state: Mutex<MixerState>,
    pub outputs: Mutex<Vec<OutputAudioSink>>,
    pub peaks: Mutex<PeakState>,
    pub player: Mutex<Option<PulsePlayer>>,
    pub stinger_ring: Mutex<Option<Arc<AudioRing>>>,
}

impl MixerShared {
    fn new() -> Self {
        Self {
            state: Mutex::new(MixerState {
                channels: Vec::new(),
                master_volume: 1.0,
                master_muted: false,
            }),
            outputs: Mutex::new(Vec::new()),
            peaks: Mutex::new(PeakState::default()),
            player: Mutex::new(None),
            stinger_ring: Mutex::new(None),
        }
    }
}

pub struct AudioEngine {
    pub shared: Arc<MixerShared>,
    rings: HashMap<String, Arc<AudioRing>>,
    recorders: HashMap<String, (String, PulseRecorder)>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub real_default_sink: Option<String>,
    pub real_default_source: Option<String>,
}

impl AudioEngine {
    pub fn new() -> Self {
        let shared = Arc::new(MixerShared::new());
        let stop = Arc::new(AtomicBool::new(false));
        let thread_shared = shared.clone();
        let thread_stop = stop.clone();
        let handle = thread::Builder::new()
            .name("camerino-mixer".to_string())
            .spawn(move || mixer_loop(thread_shared, thread_stop))
            .ok();
        Self {
            shared,
            rings: HashMap::new(),
            recorders: HashMap::new(),
            stop,
            thread: handle,
            real_default_sink: devices::default_sink(),
            real_default_source: devices::default_source(),
        }
    }

    pub fn refresh_defaults(&mut self) {
        self.real_default_sink = devices::default_sink();
        self.real_default_source = devices::default_source();
    }

    pub fn ring_for_channel(&self, channel_id: &str) -> Option<Arc<AudioRing>> {
        self.rings.get(channel_id).cloned()
    }

    pub fn sync_channels(&mut self, profile: &Profile) {
        let mut wanted_ids: Vec<String> = Vec::new();
        let mut channels: Vec<MixerChannel> = Vec::new();
        let mut any_monitor = false;

        for cfg in &profile.audio_channels {
            wanted_ids.push(cfg.id.clone());
            let ring = self
                .rings
                .entry(cfg.id.clone())
                .or_insert_with(|| Arc::new(AudioRing::new(SAMPLE_RATE as usize * 2)))
                .clone();

            let capture_device: Option<String> = match cfg.kind {
                AudioChannelKind::System => Some(cfg.device.clone().unwrap_or_else(|| {
                    format!(
                        "{}.monitor",
                        self.real_default_sink.clone().unwrap_or_default()
                    )
                })),
                AudioChannelKind::Microphone => cfg
                    .device
                    .clone()
                    .or_else(|| self.real_default_source.clone()),
                AudioChannelKind::Browser => Some(
                    cfg.device
                        .clone()
                        .unwrap_or_else(|| BROWSER_MONITOR_SOURCE.to_string()),
                ),
                AudioChannelKind::Media => None,
            };

            if let Some(device) = capture_device {
                if device.is_empty() || device == ".monitor" {
                    // invalid device; ensure no recorder
                } else {
                    let needs_restart = match self.recorders.get(&cfg.id) {
                        Some((existing_device, _)) => existing_device != &device,
                        None => true,
                    };
                    if needs_restart {
                        if let Some((_, old)) = self.recorders.remove(&cfg.id) {
                            old.stop();
                        }
                        let ring_for_cb = ring.clone();
                        if let Some(rec) =
                            PulseRecorder::start(Some(&device), SAMPLE_RATE, move |samples| {
                                ring_for_cb.push(samples);
                            })
                        {
                            self.recorders.insert(cfg.id.clone(), (device, rec));
                        }
                    }
                }
            } else if let Some((_, old)) = self.recorders.remove(&cfg.id) {
                old.stop();
            }

            if cfg.monitor {
                any_monitor = true;
            }
            channels.push(MixerChannel {
                id: cfg.id.clone(),
                volume: cfg.volume.clamp(0.0, 2.0),
                muted: cfg.muted,
                monitor: cfg.monitor,
                filters: cfg.filters.clone(),
                ring,
            });
        }

        // Stop removed recorders and drop removed rings.
        let removed: Vec<String> = self
            .recorders
            .keys()
            .filter(|id| !wanted_ids.contains(id))
            .cloned()
            .collect();
        for id in &removed {
            if let Some((_, rec)) = self.recorders.remove(id) {
                rec.stop();
            }
        }
        self.rings.retain(|id, _| wanted_ids.contains(id));

        {
            let mut state = self.shared.state.lock().unwrap();
            state.channels = channels;
            state.master_volume = profile.master_volume.clamp(0.0, 2.0);
            state.master_muted = profile.master_muted;
        }

        {
            let mut player = self.shared.player.lock().unwrap();
            if any_monitor {
                if player.is_none() {
                    *player = PulsePlayer::start(self.real_default_sink.as_deref(), SAMPLE_RATE);
                }
            } else if player.is_some() {
                *player = None;
            }
        }
    }

    pub fn add_output_sink(
        &self,
        id: u64,
        mixed: Sender<Vec<f32>>,
        tracks: Vec<(String, Sender<Vec<f32>>)>,
    ) {
        let mut outputs = self.shared.outputs.lock().unwrap();
        outputs.retain(|o| o.id != id);
        outputs.push(OutputAudioSink { id, mixed, tracks });
    }

    pub fn remove_output_sink(&self, id: u64) {
        let mut outputs = self.shared.outputs.lock().unwrap();
        outputs.retain(|o| o.id != id);
    }

    pub fn set_stinger_ring(&self, ring: Option<Arc<AudioRing>>) {
        *self.shared.stinger_ring.lock().unwrap() = ring;
    }

    pub fn peaks(&self) -> PeakState {
        self.shared.peaks.lock().unwrap().clone()
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        for (_, (_, rec)) in self.recorders.drain() {
            rec.stop();
        }
        let _ = self.shared.player.lock().unwrap().take();
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn mixer_loop(shared: Arc<MixerShared>, stop: Arc<AtomicBool>) {
    let mut dsps: HashMap<String, ChannelDsp> = HashMap::new();
    let period = Duration::from_millis(10);
    let mut next = Instant::now() + period;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now < next {
            thread::sleep(next - now);
        }
        let now = Instant::now();
        next += period;
        if next + Duration::from_millis(30) < now {
            next = now + period;
        }
        mix_step(&shared, &mut dsps);
    }
}

fn mix_step(shared: &MixerShared, dsps: &mut HashMap<String, ChannelDsp>) {
    struct Snapshot {
        channels: Vec<MixerChannel>,
        master_volume: f32,
        master_muted: bool,
    }
    let snap = {
        let state = shared.state.lock().unwrap();
        Snapshot {
            channels: state.channels.clone(),
            master_volume: state.master_volume,
            master_muted: state.master_muted,
        }
    };

    let mut mix = [0.0f32; BLOCK_SAMPLES];
    let mut monitor = [0.0f32; BLOCK_SAMPLES];
    let mut processed_blocks: Vec<(String, Vec<f32>)> = Vec::new();
    let mut channel_peaks: HashMap<String, f32> = HashMap::new();
    let mut active_ids: Vec<String> = Vec::with_capacity(snap.channels.len());

    for ch in &snap.channels {
        active_ids.push(ch.id.clone());
        let mut block = [0.0f32; BLOCK_SAMPLES];
        ch.ring.pop_block(&mut block);
        let dsp = dsps.entry(ch.id.clone()).or_default();
        dsp.process(&ch.filters, &mut block);
        let mut peak = 0.0f32;
        if ch.muted || ch.volume <= 0.0 {
            block.fill(0.0);
        } else {
            for s in block.iter_mut() {
                *s *= ch.volume;
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
            }
        }
        channel_peaks.insert(ch.id.clone(), peak);
        for i in 0..BLOCK_SAMPLES {
            mix[i] += block[i];
            if ch.monitor {
                monitor[i] += block[i];
            }
        }
        processed_blocks.push((ch.id.clone(), block.to_vec()));
    }
    dsps.retain(|id, _| active_ids.contains(id));

    // Stinger audio during transitions.
    if let Some(ring) = shared.stinger_ring.lock().unwrap().clone() {
        let mut block = [0.0f32; BLOCK_SAMPLES];
        ring.pop_block(&mut block);
        for i in 0..BLOCK_SAMPLES {
            mix[i] += block[i];
        }
    }

    let master_gain = if snap.master_muted {
        0.0
    } else {
        snap.master_volume
    };
    let mut master_peak = 0.0f32;
    for s in mix.iter_mut() {
        *s *= master_gain;
        let a = s.abs();
        if a > master_peak {
            master_peak = a;
        }
    }

    // Feed outputs.
    {
        let outputs = shared.outputs.lock().unwrap();
        for out in outputs.iter() {
            let _ = out.mixed.send(mix.to_vec());
            for (channel_id, tx) in &out.tracks {
                if let Some((_, block)) = processed_blocks.iter().find(|(id, _)| id == channel_id) {
                    let _ = tx.send(block.clone());
                }
            }
        }
    }

    // Monitoring.
    {
        let player = shared.player.lock().unwrap();
        if let Some(p) = player.as_ref() {
            p.write(&monitor);
        }
    }

    {
        let mut peaks = shared.peaks.lock().unwrap();
        peaks.channels = channel_peaks;
        peaks.master = master_peak;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_ring_roundtrip_and_padding() {
        let ring = AudioRing::new(480);
        let mut input = [0.0f32; BLOCK_SAMPLES];
        for i in 0..BLOCK_FRAMES {
            input[i * 2] = 0.25;
            input[i * 2 + 1] = -0.5;
        }
        ring.push(&input[..200]);
        let mut out = [1.0f32; BLOCK_SAMPLES];
        ring.pop_block(&mut out);
        assert_eq!(out[0], 0.25);
        assert_eq!(out[1], -0.5);
        assert_eq!(out[2 * 99], 0.25);
        assert_eq!(out[2 * 100], 0.0);
        assert_eq!(out[2 * 479 + 1], 0.0);
    }

    #[test]
    fn audio_ring_drops_oldest_when_full() {
        let ring = AudioRing::new(4);
        ring.push(&[1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0, 5.0, 5.0]);
        let mut out = [0.0f32; BLOCK_SAMPLES];
        ring.pop_block(&mut out);
        assert_eq!(out[0], 2.0);
        assert_eq!(out[2], 3.0);
        assert_eq!(out[4], 4.0);
        assert_eq!(out[6], 5.0);
        assert_eq!(out[8], 0.0);
    }
}
