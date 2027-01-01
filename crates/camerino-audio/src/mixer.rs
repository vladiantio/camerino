use crate::devices;
use crate::filter::{ChannelDsp, BLOCK_FRAMES, BLOCK_SAMPLES, SAMPLE_RATE};
use crate::pulse::{PulsePlayer, PulseRecorder};
use camerino_model::config::{
    AudioChannelConfig, AudioChannelKind, FilterConfig, Profile, SourceKind,
};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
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

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.data.clear();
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneAudioMix {
    pub from: Option<String>,
    pub to: Option<String>,
    pub from_gain: f32,
    pub to_gain: f32,
}

#[derive(Clone)]
pub struct MixerChannel {
    pub id: String,
    pub volume: f32,
    pub muted: bool,
    pub monitor: bool,
    pub filters: Vec<FilterConfig>,
    pub ring: Arc<AudioRing>,
    /// `None` for global channels (Media, Browser, legacy). Audio-only device
    /// Sources list the Scenes where they are present and audible.
    pub scene_ids: Option<Vec<String>>,
}

pub struct MixerState {
    pub channels: Vec<MixerChannel>,
    pub scene_mix: SceneAudioMix,
}

pub struct OutputAudioSink {
    pub id: u64,
    pub mixed: Sender<Vec<f32>>,
    /// Identifies a shared mixed PCM feed so multiple Outputs reusing the same
    /// encoder receive each mixer block once.
    pub mixed_feed_id: u64,
    pub tracks: Vec<(String, Sender<Vec<f32>>)>,
}

#[derive(Default, Clone)]
pub struct PeakState {
    pub channels: HashMap<String, f32>,
    pub output: f32,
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
                scene_mix: SceneAudioMix::default(),
            }),
            outputs: Mutex::new(Vec::new()),
            peaks: Mutex::new(PeakState::default()),
            player: Mutex::new(None),
            stinger_ring: Mutex::new(None),
        }
    }
}

#[derive(Clone, Debug)]
struct CaptureSpec {
    output_default: bool,
    explicit: Option<String>,
}

struct DeviceSnapshot {
    default_sink: Option<String>,
    default_source: Option<String>,
    source_names: Option<Vec<String>>,
}

pub struct AudioEngine {
    pub shared: Arc<MixerShared>,
    rings: HashMap<String, Arc<AudioRing>>,
    recorders: HashMap<String, (String, PulseRecorder)>,
    capture_specs: HashMap<String, CaptureSpec>,
    device_statuses: HashMap<String, String>,
    device_poll_rx: Receiver<DeviceSnapshot>,
    device_poll_wanted: Arc<AtomicBool>,
    device_poll_stop: Arc<AtomicBool>,
    device_poll_thread: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub real_default_sink: Option<String>,
    pub real_default_source: Option<String>,
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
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
        let (device_poll_tx, device_poll_rx) = mpsc::channel();
        let device_poll_wanted = Arc::new(AtomicBool::new(false));
        let device_poll_stop = Arc::new(AtomicBool::new(false));
        let poll_thread = thread::Builder::new()
            .name("camerino-audio-devices".to_string())
            .spawn({
                let wanted = Arc::clone(&device_poll_wanted);
                let stop = Arc::clone(&device_poll_stop);
                move || device_poll_loop(device_poll_tx, wanted, stop)
            })
            .ok();
        Self {
            shared,
            rings: HashMap::new(),
            recorders: HashMap::new(),
            capture_specs: HashMap::new(),
            device_statuses: HashMap::new(),
            device_poll_rx,
            device_poll_wanted,
            device_poll_stop,
            device_poll_thread: poll_thread,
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
        let mut wanted_specs: HashMap<String, CaptureSpec> = HashMap::new();
        let mut any_monitor = false;

        for cfg in &profile.audio_channels {
            wanted_ids.push(cfg.id.clone());
            let ring = self
                .rings
                .entry(cfg.id.clone())
                .or_insert_with(|| Arc::new(AudioRing::new(SAMPLE_RATE as usize * 2)))
                .clone();

            let scene_ids = channel_scene_ids(profile, cfg);

            match capture_spec_for(profile, cfg) {
                Some(spec) => {
                    let device = resolve_capture_device(
                        &spec,
                        self.real_default_sink.as_deref(),
                        self.real_default_source.as_deref(),
                    );
                    wanted_specs.insert(cfg.id.clone(), spec);
                    self.apply_capture(&cfg.id, device, ring.clone());
                }
                None => {
                    if let Some((_, old)) = self.recorders.remove(&cfg.id) {
                        old.stop();
                    }
                    if matches!(
                        cfg.kind,
                        AudioChannelKind::AudioInput | AudioChannelKind::AudioOutput
                    ) {
                        self.set_device_status(&cfg.id, "Device unavailable".to_string());
                    } else {
                        self.remove_device_status(&cfg.id);
                    }
                }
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
                scene_ids,
            });
        }

        self.capture_specs = wanted_specs;
        self.device_poll_wanted
            .store(!self.capture_specs.is_empty(), Ordering::Relaxed);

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
        self.device_statuses.retain(|id, _| wanted_ids.contains(id));

        {
            let mut state = self.shared.state.lock().unwrap();
            state.channels = channels;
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

    pub fn set_scene_mix(&self, scene_mix: SceneAudioMix) {
        let mut state = self.shared.state.lock().unwrap();
        state.scene_mix = scene_mix;
    }

    pub fn channel_scene_gain(&self, channel_id: &str) -> f32 {
        let state = self.shared.state.lock().unwrap();
        state
            .channels
            .iter()
            .find(|channel| channel.id == channel_id)
            .map(|channel| scene_gate(channel.scene_ids.as_deref(), &state.scene_mix))
            .unwrap_or(1.0)
    }

    pub fn channel_active_in_program(&self, channel_id: &str) -> bool {
        self.channel_scene_gain(channel_id) > 0.0
    }

    pub fn device_status(&self, channel_id: &str) -> Option<String> {
        self.device_statuses.get(channel_id).cloned()
    }

    /// Applies the latest device snapshot from the background poller and
    /// retries captures whose device was unavailable. Never shells out on the
    /// GTK main thread.
    pub fn poll_devices(&mut self) {
        let mut latest = None;
        while let Ok(snapshot) = self.device_poll_rx.try_recv() {
            latest = Some(snapshot);
        }
        let Some(snapshot) = latest else {
            return;
        };
        if self.capture_specs.is_empty() {
            return;
        }
        self.real_default_sink = snapshot.default_sink;
        self.real_default_source = snapshot.default_source;
        let available = snapshot.source_names;
        let ids: Vec<String> = self.capture_specs.keys().cloned().collect();
        for id in ids {
            let Some(spec) = self.capture_specs.get(&id).cloned() else {
                continue;
            };
            let desired = resolve_capture_device(
                &spec,
                self.real_default_sink.as_deref(),
                self.real_default_source.as_deref(),
            );
            let exists = match (&desired, &available) {
                (Some(device), Some(names)) => names.iter().any(|name| name == device),
                (Some(_), None) => true,
                (None, _) => false,
            };
            if exists {
                if let Some(ring) = self.rings.get(&id).cloned() {
                    self.apply_capture(&id, desired, ring);
                }
            } else {
                if let Some((_, old)) = self.recorders.remove(&id) {
                    old.stop();
                }
                self.set_device_status(&id, "Device unavailable".to_string());
            }
        }
    }

    fn apply_capture(&mut self, channel_id: &str, desired: Option<String>, ring: Arc<AudioRing>) {
        let Some(device) = desired.filter(|d| !d.is_empty() && d != ".monitor") else {
            if let Some((_, old)) = self.recorders.remove(channel_id) {
                old.stop();
            }
            self.set_device_status(channel_id, "Device unavailable".to_string());
            return;
        };
        let needs_restart = match self.recorders.get(channel_id) {
            Some((existing_device, _)) => existing_device != &device,
            None => true,
        };
        if needs_restart {
            if let Some((_, old)) = self.recorders.remove(channel_id) {
                old.stop();
            }
            let ring_for_cb = ring;
            if let Some(rec) = PulseRecorder::start(Some(&device), SAMPLE_RATE, move |samples| {
                ring_for_cb.push(samples);
            }) {
                self.recorders.insert(channel_id.to_string(), (device, rec));
            }
        }
        let status = if self.recorders.contains_key(channel_id) {
            "Capturing"
        } else {
            "Device unavailable"
        };
        self.set_device_status(channel_id, status.to_string());
    }

    fn set_device_status(&mut self, channel_id: &str, status: String) {
        if self.device_statuses.get(channel_id) == Some(&status) {
            return;
        }
        self.device_statuses.insert(channel_id.to_string(), status);
    }

    fn remove_device_status(&mut self, channel_id: &str) {
        self.device_statuses.remove(channel_id);
    }

    pub fn add_output_sink(
        &self,
        id: u64,
        mixed: Sender<Vec<f32>>,
        mixed_feed_id: u64,
        tracks: Vec<(String, Sender<Vec<f32>>)>,
    ) {
        let mut outputs = self.shared.outputs.lock().unwrap();
        outputs.retain(|o| o.id != id);
        outputs.push(OutputAudioSink {
            id,
            mixed,
            mixed_feed_id,
            tracks,
        });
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

    fn stop_device_poller(&mut self) {
        self.device_poll_stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.device_poll_thread.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        self.stop_device_poller();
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
        self.stop_device_poller();
    }
}

fn device_poll_loop(tx: Sender<DeviceSnapshot>, wanted: Arc<AtomicBool>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Acquire) {
        thread::park_timeout(Duration::from_secs(2));
        if stop.load(Ordering::Acquire) {
            break;
        }
        if !wanted.load(Ordering::Relaxed) {
            continue;
        }
        let snapshot = DeviceSnapshot {
            default_sink: devices::default_sink(),
            default_source: devices::default_source(),
            source_names: devices::list_source_names(),
        };
        if tx.send(snapshot).is_err() {
            break;
        }
    }
}

fn channel_scene_ids(profile: &Profile, cfg: &AudioChannelConfig) -> Option<Vec<String>> {
    match cfg.kind {
        AudioChannelKind::AudioInput | AudioChannelKind::AudioOutput => {
            let source_id = cfg.source_id.as_deref();
            Some(
                profile
                    .scenes
                    .iter()
                    .filter(|scene| {
                        scene.placements.iter().any(|placement| {
                            placement.visible && source_id == Some(placement.source_id.as_str())
                        })
                    })
                    .map(|scene| scene.id.clone())
                    .collect(),
            )
        }
        _ => None,
    }
}

fn capture_spec_for(profile: &Profile, cfg: &AudioChannelConfig) -> Option<CaptureSpec> {
    match cfg.kind {
        AudioChannelKind::System => Some(CaptureSpec {
            output_default: true,
            explicit: cfg.device.clone().filter(|d| !d.is_empty()),
        }),
        AudioChannelKind::Microphone => Some(CaptureSpec {
            output_default: false,
            explicit: cfg.device.clone().filter(|d| !d.is_empty()),
        }),
        AudioChannelKind::Browser => Some(CaptureSpec {
            output_default: false,
            explicit: Some(
                cfg.device
                    .clone()
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| BROWSER_MONITOR_SOURCE.to_string()),
            ),
        }),
        AudioChannelKind::Media => None,
        AudioChannelKind::AudioInput => {
            let source = cfg
                .source_id
                .as_deref()
                .and_then(|id| profile.source(id))
                .map(|source| &source.kind);
            match source {
                Some(SourceKind::AudioInput { device }) => Some(CaptureSpec {
                    output_default: false,
                    explicit: device.clone().filter(|d| !d.is_empty()),
                }),
                _ => None,
            }
        }
        AudioChannelKind::AudioOutput => {
            let source = cfg
                .source_id
                .as_deref()
                .and_then(|id| profile.source(id))
                .map(|source| &source.kind);
            match source {
                Some(SourceKind::AudioOutput { device }) => Some(CaptureSpec {
                    output_default: true,
                    explicit: device.clone().filter(|d| !d.is_empty()),
                }),
                _ => None,
            }
        }
    }
}

fn resolve_capture_device(
    spec: &CaptureSpec,
    default_sink: Option<&str>,
    default_source: Option<&str>,
) -> Option<String> {
    if let Some(explicit) = spec.explicit.as_ref().filter(|d| !d.is_empty()) {
        return Some(explicit.clone());
    }
    if spec.output_default {
        default_sink
            .filter(|sink| !sink.is_empty())
            .map(|sink| format!("{sink}.monitor"))
            .filter(|device| device != ".monitor")
    } else {
        default_source
            .filter(|source| !source.is_empty())
            .map(str::to_string)
    }
}

fn scene_gate(scene_ids: Option<&[String]>, scene_mix: &SceneAudioMix) -> f32 {
    let Some(scene_ids) = scene_ids else {
        return 1.0;
    };
    let in_from = scene_mix
        .from
        .as_ref()
        .is_some_and(|scene| scene_ids.iter().any(|id| id == scene));
    let in_to = scene_mix
        .to
        .as_ref()
        .is_some_and(|scene| scene_ids.iter().any(|id| id == scene));
    if in_from && in_to {
        1.0
    } else if in_from {
        scene_mix.from_gain
    } else if in_to {
        scene_mix.to_gain
    } else {
        0.0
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
        scene_mix: SceneAudioMix,
    }
    let snap = {
        let state = shared.state.lock().unwrap();
        Snapshot {
            channels: state.channels.clone(),
            scene_mix: state.scene_mix.clone(),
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
        let scene_gain = scene_gate(ch.scene_ids.as_deref(), &snap.scene_mix);
        let mut peak = 0.0f32;
        if ch.muted || ch.volume <= 0.0 || scene_gain <= 0.0001 {
            block.fill(0.0);
        } else {
            let gain = ch.volume * scene_gain;
            for s in block.iter_mut() {
                *s *= gain;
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

    let mut output_peak = 0.0f32;
    for s in mix.iter() {
        let a = s.abs();
        if a > output_peak {
            output_peak = a;
        }
    }

    // Feed outputs. Outputs that reuse the same mixed encoder feed share a
    // mixed_feed_id, so the block is sent once per distinct feed.
    {
        let outputs = shared.outputs.lock().unwrap();
        let mut fed_mixed: Vec<u64> = Vec::new();
        for out in outputs.iter() {
            if !fed_mixed.contains(&out.mixed_feed_id) {
                let _ = out.mixed.send(mix.to_vec());
                fed_mixed.push(out.mixed_feed_id);
            }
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
        peaks.output = output_peak;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_mixed_feed_id_delivers_one_block_per_tick() {
        let shared = MixerShared::new();
        let (tx_one, rx_one) = mpsc::channel();
        let (tx_two, rx_two) = mpsc::channel();
        shared.outputs.lock().unwrap().push(OutputAudioSink {
            id: 1,
            mixed: tx_one,
            mixed_feed_id: 7,
            tracks: Vec::new(),
        });
        shared.outputs.lock().unwrap().push(OutputAudioSink {
            id: 2,
            mixed: tx_two,
            mixed_feed_id: 7,
            tracks: Vec::new(),
        });
        let mut dsps = HashMap::new();
        mix_step(&shared, &mut dsps);
        assert_eq!(rx_one.try_iter().count(), 1);
        assert_eq!(rx_two.try_iter().count(), 0);

        shared.outputs.lock().unwrap().retain(|out| out.id != 1);
        mix_step(&shared, &mut dsps);
        assert_eq!(rx_two.try_iter().count(), 1);
    }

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

    #[test]
    fn scene_gate_follows_program_scene_and_transitions() {
        use camerino_model::config::{SceneConfig, SourceConfig, SourceKind, SourcePlacement};
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let rest = SceneAudioMix {
            from: None,
            to: Some("scene-1".into()),
            from_gain: 0.0,
            to_gain: 1.0,
        };
        assert_eq!(scene_gate(None, &rest), 1.0);
        assert_eq!(scene_gate(Some(&ids(&["scene-1"])), &rest), 1.0);
        assert_eq!(scene_gate(Some(&ids(&["scene-2"])), &rest), 0.0);
        assert_eq!(scene_gate(Some(&[]), &rest), 0.0);

        let half = std::f32::consts::FRAC_1_SQRT_2;
        let fade = SceneAudioMix {
            from: Some("scene-1".into()),
            to: Some("scene-2".into()),
            from_gain: half,
            to_gain: half,
        };
        assert!((scene_gate(Some(&ids(&["scene-1"])), &fade) - half).abs() < 1e-6);
        assert!((scene_gate(Some(&ids(&["scene-2"])), &fade) - half).abs() < 1e-6);
        assert_eq!(scene_gate(Some(&ids(&["scene-1", "scene-2"])), &fade), 1.0);
        assert_eq!(scene_gate(Some(&ids(&["scene-3"])), &fade), 0.0);

        let stinger_before = SceneAudioMix {
            from: Some("scene-1".into()),
            to: None,
            from_gain: 1.0,
            to_gain: 0.0,
        };
        assert_eq!(scene_gate(Some(&ids(&["scene-1"])), &stinger_before), 1.0);
        assert_eq!(scene_gate(Some(&ids(&["scene-2"])), &stinger_before), 0.0);

        let mut profile = Profile::default();
        profile.scenes.push(SceneConfig::new("scene-2", "Scene 2"));
        let input = SourceKind::AudioInput { device: None };
        profile
            .sources
            .push(SourceConfig::new("src-mic", "Mic", input.clone()));
        profile.audio_channels.push(AudioChannelConfig::new(
            "audio-mic".into(),
            "Mic".into(),
            AudioChannelKind::AudioInput,
            None,
            Some("src-mic".into()),
        ));
        let spec = capture_spec_for(&profile, &profile.audio_channels[0]).unwrap();
        assert_eq!(
            resolve_capture_device(&spec, Some("out"), Some("in")),
            Some("in".to_string())
        );
        let output = SourceKind::AudioOutput {
            device: Some("sink.monitor".into()),
        };
        profile
            .sources
            .push(SourceConfig::new("src-sys", "System", output.clone()));
        profile.audio_channels.push(AudioChannelConfig::new(
            "audio-sys".into(),
            "System".into(),
            AudioChannelKind::AudioOutput,
            None,
            Some("src-sys".into()),
        ));
        let spec = capture_spec_for(&profile, &profile.audio_channels[1]).unwrap();
        assert_eq!(
            resolve_capture_device(&spec, Some("out"), Some("in")),
            Some("sink.monitor".to_string())
        );
        assert_eq!(
            channel_scene_ids(&profile, &profile.audio_channels[0]),
            Some(Vec::new())
        );
        let mut placement = SourcePlacement::new("src-mic", &input, 1920, 1080);
        profile.scenes[0].placements.push(placement.clone());
        profile.scenes[1].placements.push(placement.clone());
        assert_eq!(
            channel_scene_ids(&profile, &profile.audio_channels[0]),
            Some(vec!["scene-1".to_string(), "scene-2".to_string()])
        );
        profile.scenes[1].placements[0].visible = false;
        assert_eq!(
            channel_scene_ids(&profile, &profile.audio_channels[0]),
            Some(vec!["scene-1".to_string()])
        );
        placement.visible = true;
        profile.scenes[0].placements[0] = placement;
        assert_eq!(
            channel_scene_ids(&profile, &profile.audio_channels[1]),
            Some(Vec::new())
        );
    }
}
