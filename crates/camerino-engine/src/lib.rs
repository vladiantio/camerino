mod background;
mod browser;
mod fps;
mod lifecycle;
pub mod media;
mod outputs;
mod preview;
mod render;
mod sources;
pub mod stinger;
pub mod streaming;
pub mod transitions;

pub use browser::{
    BrowserScriptDialogKind, BrowserUiEvent, BROWSER_MODIFIER_ALT, BROWSER_MODIFIER_CAPS_LOCK,
    BROWSER_MODIFIER_CONTROL, BROWSER_MODIFIER_META, BROWSER_MODIFIER_POINTER_BUTTON1,
    BROWSER_MODIFIER_POINTER_BUTTON2, BROWSER_MODIFIER_POINTER_BUTTON3,
    BROWSER_MODIFIER_POINTER_BUTTON4, BROWSER_MODIFIER_POINTER_BUTTON5, BROWSER_MODIFIER_SHIFT,
    BROWSER_POINTER_ENTER, BROWSER_POINTER_LEAVE, BROWSER_POINTER_MOVE,
};

use crate::background::{BackgroundFilterInput, BackgroundMaskState, BackgroundState};
use crate::media::MediaRuntime;
use crate::stinger::StingerRuntime;
use camerino_audio::filter::SAMPLE_RATE;
use camerino_audio::mixer::{AudioEngine, AudioRing, SceneAudioMix};
use camerino_capture::portal::{self, PortalEvent, PortalSource, PortalStarted};
use camerino_capture::pw::PipeWireCaptureBackend;
use camerino_capture::v4l2 as camera_v4l2;
use camerino_contracts::capture::{CaptureBackend, CaptureStream};
use camerino_contracts::clock::{system_clock, Clock};
use camerino_contracts::frame::VideoFrame;
use camerino_contracts::output::{OutputBackend, OutputKind};
use camerino_model::bounds;
use camerino_model::config::YuvConversionSpec;
use camerino_model::config::{
    AudioChannelKind, BackdropFilterConfig, BrowserMode, CanvasConfig, PreviewConfig, Profile,
    RecordingConfig, ScaleFilter, SceneConfig, ShadowConfig, ShadowKind, SourceConfig, SourceKind,
    SourcePlacement, VideoFilterConfig,
};
use camerino_output::backend::RealOutputBackend;
use camerino_render::gl::{
    GlEngine, GlTarget, YuvFrameConverter, FLAG_COPY, FLAG_FLIP, FLAG_MIRROR_H, FLAG_MIRROR_V,
    FLAG_OPAQUE, FLAG_PREMULT, FLAG_SWIZZLE, TARGET_R8, TARGET_RGB8,
};
use camerino_render::render_util::{color_to_rgb, load_image, render_text};
use camerino_web::{WebEngine, WebView};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{c_int, c_void};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum EngineEvent {
    Info(String),
    Error(String),
    StreamReconnecting,
    StreamReconnected,
    SourceToken {
        source_id: String,
        token: Option<String>,
    },
    RecordingSaved(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideDir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Debug)]
pub enum TransitionSpec {
    Cut,
    Fade {
        duration_ms: u32,
    },
    Slide {
        dir: SlideDir,
        duration_ms: u32,
    },
    Stinger {
        path: String,
        point_ms: u64,
        audio: bool,
    },
}

enum ActiveTransitionKind {
    Fade {
        duration_ms: u32,
    },
    Slide {
        dir: SlideDir,
        duration_ms: u32,
    },
    Stinger {
        runtime: StingerRuntime,
        point_ms: u64,
        duration_ms: u64,
    },
}

struct ActiveTransition {
    from_scene: String,
    to_scene: String,
    kind: ActiveTransitionKind,
    started: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingSceneAction {
    SceneChange { cut: bool },
    SelectPreview,
    TakeTransition,
    CutToPreview,
}

struct PendingSceneChange {
    target_scene: String,
    action: PendingSceneAction,
    wait_sources: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SourceLoadStatus {
    Ready,
    Pending,
    Failed(String),
}

impl ActiveTransition {
    pub(crate) fn elapsed_ms(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.started).as_millis() as u64
    }

    pub(crate) fn is_finished(&self, now: Instant) -> bool {
        self.elapsed_ms(now) >= self.duration_ms()
    }

    fn duration_ms(&self) -> u64 {
        match &self.kind {
            ActiveTransitionKind::Fade { duration_ms } => *duration_ms as u64,
            ActiveTransitionKind::Slide { duration_ms, .. } => *duration_ms as u64,
            ActiveTransitionKind::Stinger { duration_ms, .. } => *duration_ms,
        }
    }
}

enum BrowserWebEvent {
    Cursor(Option<String>),
    ScriptDialog {
        id: i32,
        kind: BrowserScriptDialogKind,
        message: String,
        default_text: String,
    },
    Auth {
        id: i32,
        host: String,
        port: u16,
        realm: String,
        is_proxy: bool,
        retry: bool,
    },
    FileChooser {
        id: i32,
        multiple: bool,
    },
}

struct BrowserShared {
    target: GlTarget,
    gl: Rc<GlEngine>,
    temp_texture: u32,
    temp_w: u32,
    temp_h: u32,
    width: u32,
    height: u32,
    seq: u64,
    load_state: u8,
    needed: bool,
    events: Vec<BrowserWebEvent>,
}

impl Drop for BrowserShared {
    fn drop(&mut self) {
        if self.temp_texture != 0 {
            self.gl.texture_destroy(self.temp_texture);
            self.temp_texture = 0;
        }
    }
}

struct BrowserRuntime {
    view: WebView,
    shared: Rc<RefCell<BrowserShared>>,
    muted: bool,
    visible: bool,
    shared_needed: bool,
}

enum SourceTexture {
    None,
    Texture {
        texture: u32,
        width: u32,
        height: u32,
        flags: c_int,
    },
    Browser,
}

struct DmaBufFrame {
    fd: i32,
    stride: u32,
    offset: u32,
    fourcc: u32,
    modifier: u64,
}

impl Drop for DmaBufFrame {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
        }
    }
}

struct CaptureLatest {
    data: Vec<u8>,
    dma: Option<DmaBufFrame>,
    width: u32,
    height: u32,
    format_code: u32,
    generation: u64,
}

struct CaptureRuntime {
    latest: Arc<Mutex<CaptureLatest>>,
    wanted: Arc<AtomicBool>,
    _capture: Box<dyn CaptureStream>,
    uploaded_generation: u64,
    import_error_logged: bool,
    prefer_cpu: bool,
    target_id: Option<u32>,
    target_object: String,
    fixed_format: Option<(u32, u32, u32)>,
}

impl CaptureRuntime {
    fn stop(&mut self) {
        self._capture.stop();
    }
}

struct SourceRuntime {
    fingerprint: String,
    texture: SourceTexture,
    media: Option<MediaRuntime>,
    browser: Option<BrowserRuntime>,
    capture: Option<CaptureRuntime>,
    portal_stop: Option<tokio::sync::oneshot::Sender<()>>,
    token: Option<String>,
    capture_status: String,
    camera_device: Option<String>,
    camera_defaults: HashMap<String, i64>,
    camera_applied_controls: BTreeMap<String, i64>,
    camera_apply_error: Option<String>,
    background: BackgroundState,
}

impl SourceRuntime {
    fn empty(fingerprint: String) -> Self {
        Self {
            fingerprint,
            texture: SourceTexture::None,
            media: None,
            browser: None,
            capture: None,
            portal_stop: None,
            token: None,
            capture_status: String::new(),
            camera_device: None,
            camera_defaults: HashMap::new(),
            camera_applied_controls: BTreeMap::new(),
            camera_apply_error: None,
            background: BackgroundState::default(),
        }
    }
}

pub struct RecordingHandle {
    pub kind: OutputKind,
    mode: RecordingMode,
    conversion: YuvConversionSpec,
    clock: Arc<dyn Clock>,
}

enum RecordingMode {
    Own(OwnRecordingState),
    Shared(SharedRecordingState),
}

struct OwnRecordingState {
    started_at: Instant,
    paused: bool,
    paused_total: Duration,
    paused_since: Option<Instant>,
}

struct SharedRecordingState {
    rec: RecordingConfig,
    track_channels: Vec<(String, String)>,
    started_at: Instant,
    frozen_elapsed: Duration,
    paused: bool,
}

impl OwnRecordingState {
    fn new(now: Instant) -> Self {
        Self {
            started_at: now,
            paused: false,
            paused_total: Duration::ZERO,
            paused_since: None,
        }
    }

    fn is_paused(&self) -> bool {
        self.paused
    }

    fn elapsed(&self, now: Instant) -> Duration {
        let running = now.saturating_duration_since(self.started_at);
        let mut paused = self.paused_total;
        if let Some(since) = self.paused_since {
            paused += now.saturating_duration_since(since);
        }
        running.saturating_sub(paused)
    }

    fn pause(&mut self, now: Instant) {
        if !self.paused {
            self.paused = true;
            self.paused_since = Some(now);
        }
    }

    fn resume(&mut self, now: Instant) {
        if self.paused {
            if let Some(since) = self.paused_since.take() {
                self.paused_total += now.saturating_duration_since(since);
            }
            self.paused = false;
        }
    }
}

impl RecordingHandle {
    pub fn is_paused(&self) -> bool {
        match &self.mode {
            RecordingMode::Own(state) => state.is_paused(),
            RecordingMode::Shared(state) => state.paused,
        }
    }

    pub fn elapsed(&self) -> Duration {
        let now = self.clock.now();
        match &self.mode {
            RecordingMode::Own(state) => state.elapsed(now),
            RecordingMode::Shared(state) => {
                if state.paused {
                    state.frozen_elapsed
                } else {
                    now.saturating_duration_since(state.started_at)
                }
            }
        }
    }

    pub fn uses_stream_encoder(&self) -> bool {
        matches!(&self.mode, RecordingMode::Shared(_))
    }

    pub(crate) fn conversion(&self) -> YuvConversionSpec {
        self.conversion
    }

    pub(crate) fn is_own(&self) -> bool {
        matches!(&self.mode, RecordingMode::Own(_))
    }

    pub(crate) fn shared_tracks(&self) -> Option<Vec<(String, String)>> {
        match &self.mode {
            RecordingMode::Shared(state) => Some(state.track_channels.clone()),
            RecordingMode::Own(_) => None,
        }
    }
}

const STREAM_RECONNECT_BACKOFF_SECS: [u64; 5] = [1, 2, 4, 8, 16];
const STREAM_RECONNECT_MAX_BACKOFF_SECS: u64 = 30;
const ADAPTIVE_PRESSURE_HOLD: Duration = Duration::from_secs(2);
const ADAPTIVE_STABLE_BEFORE_UP: Duration = Duration::from_secs(30);
const ADAPTIVE_RETRY_DELAY: Duration = Duration::from_secs(2);
const OUTPUT_READBACK_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);

fn reconnect_delay(attempt: u32) -> Duration {
    let secs = STREAM_RECONNECT_BACKOFF_SECS
        .get(attempt as usize)
        .copied()
        .unwrap_or(STREAM_RECONNECT_MAX_BACKOFF_SECS);
    Duration::from_secs(secs)
}

enum StreamPhase {
    Live,
    Reconnecting {
        attempt: u32,
        next_attempt_at: Option<Instant>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdaptiveDecision {
    None,
    Down { immediate: bool },
    Up,
}

pub struct StreamHandle {
    key: String,
    clock: Arc<dyn Clock>,
    started_at: Instant,
    phase: StreamPhase,
    sink_present: bool,
    audio_sink_id: Option<u64>,
    stall_timeout: Duration,
    ladder: Vec<u32>,
    rung: usize,
    audio_bitrate_kbps: u32,
    pressure_since: Option<Instant>,
    stable_since: Option<Instant>,
    adjust_retry_at: Option<Instant>,
    conversion: YuvConversionSpec,
}

impl StreamHandle {
    pub fn elapsed(&self) -> Duration {
        self.clock.now().saturating_duration_since(self.started_at)
    }

    pub fn is_reconnecting(&self) -> bool {
        matches!(self.phase, StreamPhase::Reconnecting { .. })
    }

    pub fn bitrate_kbps(&self) -> u32 {
        self.ladder.get(self.rung).copied().unwrap_or(0)
    }

    pub fn total_bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps().saturating_add(self.audio_bitrate_kbps)
    }

    pub(crate) fn note_lost(&mut self, now: Instant, was_live: bool) -> Option<Duration> {
        if was_live {
            self.phase = StreamPhase::Reconnecting {
                attempt: 0,
                next_attempt_at: Some(now + reconnect_delay(0)),
            };
            None
        } else if let StreamPhase::Reconnecting {
            attempt,
            next_attempt_at,
        } = &mut self.phase
        {
            *attempt = attempt.saturating_add(1);
            let delay = reconnect_delay(*attempt);
            *next_attempt_at = Some(now + delay);
            Some(delay)
        } else {
            None
        }
    }

    pub(crate) fn note_reconnect_failed(&mut self, now: Instant) -> Duration {
        if let StreamPhase::Reconnecting {
            attempt,
            next_attempt_at,
        } = &mut self.phase
        {
            *attempt = attempt.saturating_add(1);
            let delay = reconnect_delay(*attempt);
            *next_attempt_at = Some(now + delay);
            delay
        } else {
            reconnect_delay(0)
        }
    }

    pub(crate) fn note_reconnected(&mut self) {
        self.phase = StreamPhase::Live;
    }

    pub(crate) fn reconnect_due(&self, now: Instant) -> bool {
        matches!(
            &self.phase,
            StreamPhase::Reconnecting {
                next_attempt_at: Some(at),
                ..
            } if now >= *at
        )
    }

    fn update_adaptive(
        &mut self,
        now: Instant,
        enabled: bool,
        suspended: bool,
        started: bool,
        dropped: bool,
        pressure: bool,
    ) -> AdaptiveDecision {
        if !enabled || suspended {
            self.pressure_since = None;
            self.stable_since = None;
            return AdaptiveDecision::None;
        }
        if self.adjust_retry_at.is_some_and(|at| now < at) {
            return AdaptiveDecision::None;
        }
        self.adjust_retry_at = None;
        let can_down = self.rung + 1 < self.ladder.len();
        let can_up = self.rung > 0;
        if dropped || pressure {
            self.stable_since = None;
            if !started {
                self.pressure_since = None;
                return AdaptiveDecision::None;
            }
            if !can_down {
                self.pressure_since = None;
                return AdaptiveDecision::None;
            }
            if dropped {
                self.pressure_since = None;
                return AdaptiveDecision::Down { immediate: true };
            }
            let since = *self.pressure_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= ADAPTIVE_PRESSURE_HOLD {
                self.pressure_since = None;
                return AdaptiveDecision::Down { immediate: false };
            }
            return AdaptiveDecision::None;
        }
        self.pressure_since = None;
        if started && can_up {
            let since = *self.stable_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= ADAPTIVE_STABLE_BEFORE_UP {
                self.stable_since = None;
                return AdaptiveDecision::Up;
            }
        } else {
            self.stable_since = None;
        }
        AdaptiveDecision::None
    }
}

const PREVIEW_RING_SLOTS: usize = 6;

#[derive(Clone, Copy, Debug)]
pub struct ExportedPreviewInfo {
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub stride: u32,
    pub offset: u32,
}

pub struct ExportedPreviewParts {
    pub info: ExportedPreviewInfo,
    pub fd: i32,
    pub released: Arc<AtomicBool>,
}

pub struct ExportedPreview {
    info: ExportedPreviewInfo,
    fd: i32,
    released: Arc<AtomicBool>,
}

impl ExportedPreview {
    pub fn fourcc(&self) -> u32 {
        self.info.fourcc
    }

    pub fn modifier(&self) -> u64 {
        self.info.modifier
    }

    pub fn into_parts(self) -> ExportedPreviewParts {
        let this = std::mem::ManuallyDrop::new(self);
        ExportedPreviewParts {
            info: this.info,
            fd: this.fd,
            released: this.released.clone(),
        }
    }
}

impl Drop for ExportedPreview {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
        }
        self.released.store(true, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewExportError {
    Busy,
    Unavailable,
}

struct PreviewDmabufRing {
    targets: Vec<GlTarget>,
    leases: Vec<Option<Arc<AtomicBool>>>,
    next: usize,
    gl: Rc<GlEngine>,
}

impl PreviewDmabufRing {
    fn new(gl: Rc<GlEngine>, w: u32, h: u32) -> Self {
        let targets = (0..PREVIEW_RING_SLOTS)
            .map(|_| {
                // Opaque targets export as XB24/RGBX8; alpha-bearing fourccs
                // are rejected by GtkGraphicsOffload even when alpha is unused.
                gl.target_new_format(w, h, TARGET_RGB8)
                    .unwrap_or_else(|| gl.target_new(w, h))
            })
            .collect();
        Self {
            targets,
            leases: vec![None; PREVIEW_RING_SLOTS],
            next: 0,
            gl,
        }
    }

    fn resize(&mut self, w: u32, h: u32) {
        for target in &mut self.targets {
            target.resize(w, h);
        }
    }

    fn export(&mut self, source: &GlTarget) -> Result<ExportedPreview, PreviewExportError> {
        if !self.gl.has_dmabuf_export() {
            return Err(PreviewExportError::Unavailable);
        }
        let mut chosen = None;
        for offset in 0..PREVIEW_RING_SLOTS {
            let idx = (self.next + offset) % PREVIEW_RING_SLOTS;
            let free = match &self.leases[idx] {
                None => true,
                Some(flag) => flag.load(Ordering::Acquire),
            };
            if free {
                chosen = Some(idx);
                break;
            }
        }
        let Some(idx) = chosen else {
            return Err(PreviewExportError::Busy);
        };
        self.next = (idx + 1) % PREVIEW_RING_SLOTS;
        let target = &self.targets[idx];
        // Copy the preview target into the export slot without sampling the
        // source flipped: exported DMA-BUF rows are top-down, while the
        // render target's GL texture stores the scene bottom-up.
        self.gl.bind_target(Some(target));
        self.gl.draw_target_ex(
            target,
            source,
            0.0,
            0.0,
            source.width as f32,
            source.height as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_COPY | FLAG_OPAQUE,
            1.0,
        );
        let Some(raw) = self.gl.export_target_dmabuf(target) else {
            self.leases[idx] = None;
            return Err(PreviewExportError::Unavailable);
        };
        let released = Arc::new(AtomicBool::new(false));
        self.leases[idx] = Some(released.clone());
        Ok(ExportedPreview {
            info: ExportedPreviewInfo {
                width: target.width,
                height: target.height,
                fourcc: raw.fourcc,
                modifier: raw.modifier,
                stride: raw.stride,
                offset: raw.offset,
            },
            fd: raw.fd,
            released,
        })
    }
}

#[derive(Default)]
struct FilterScratch {
    a: Option<GlTarget>,
    b: Option<GlTarget>,
}

impl FilterScratch {
    fn ensure(&mut self, gl: &GlEngine, w: u32, h: u32) -> Option<(&GlTarget, &GlTarget)> {
        let w = w.max(1);
        let h = h.max(1);
        if self.a.is_none() {
            self.a = Some(gl.target_new(w, h));
        }
        if self.b.is_none() {
            self.b = Some(gl.target_new(w, h));
        }
        let a = self.a.as_mut()?;
        a.resize(w, h);
        let b = self.b.as_mut()?;
        b.resize(w, h);
        Some((self.a.as_ref()?, self.b.as_ref()?))
    }
}

pub struct Engine {
    pub profile: Profile,
    preview_config: PreviewConfig,
    preview_target: GlTarget,
    program_target: GlTarget,
    program_preview_target: GlTarget,
    preview_ring: PreviewDmabufRing,
    program_preview_ring: PreviewDmabufRing,
    web_preview_max: (u32, u32),
    web_preview_target: Option<GlTarget>,
    web_preview_dirty: bool,
    web_browser_seen: HashMap<String, u64>,
    scene_a: GlTarget,
    scene_b: GlTarget,
    sources: HashMap<String, SourceRuntime>,
    web_engine: Option<WebEngine>,
    pub preview_scene_id: String,
    pub program_scene_id: String,
    transition: Option<ActiveTransition>,
    pending_scene_change: Option<PendingSceneChange>,
    last_random_kind: Option<String>,
    stinger_texture: u32,
    stinger_tex_w: u32,
    stinger_tex_h: u32,
    stinger_uploaded_generation: u64,
    pub recording: Option<RecordingHandle>,
    pub stream: Option<StreamHandle>,
    output: Box<dyn OutputBackend>,
    capture: Arc<dyn CaptureBackend>,
    recording_sink_id: Option<u64>,
    next_sink_id: u64,
    pub audio: AudioEngine,
    portal_tx: Sender<PortalEvent>,
    portal_rx: Receiver<PortalEvent>,
    pub events: Vec<EngineEvent>,
    pub last_tick: Instant,
    clock: Arc<dyn Clock>,
    preview_dirty: bool,
    program_target_fresh: bool,
    browser_seen: HashMap<String, u64>,
    browser_interactions: HashMap<String, crate::browser::BrowserInteraction>,
    browser_interactions_open: HashSet<String>,
    portal_selection_pending: HashSet<String>,
    media_paused_sources: HashSet<String>,
    preview_active: bool,
    web_preview_active: bool,
    browser_clipboard_text: Option<String>,
    browser_clear_in_progress: bool,
    browser_data_cleared_notice: bool,
    output_fps: crate::fps::OutputFps,
    yuv_converters: HashMap<YuvConversionSpec, YuvFrameConverter>,
    filter_scratch: RefCell<FilterScratch>,
    backdrop_scratch: RefCell<FilterScratch>,
    drop_shadow_scratch: RefCell<FilterScratch>,
    background_state: RefCell<HashMap<String, BackgroundMaskState>>,
    vision_sessions: HashMap<camerino_vision::Model, Arc<Mutex<camerino_vision::Session>>>,
    modnet_download: Option<background::ModnetDownload>,
    background_epoch: u64,
    gl: Rc<GlEngine>,
}

fn scene_audio_mix_for_transition(
    kind: u8,
    progress: f32,
    elapsed_ms: f64,
    point_ms: u64,
    from: String,
    to: String,
) -> SceneAudioMix {
    match kind {
        0 | 1 => {
            let t = progress.clamp(0.0, 1.0);
            SceneAudioMix {
                from: Some(from),
                to: Some(to),
                from_gain: (t * std::f32::consts::FRAC_PI_2).cos(),
                to_gain: (t * std::f32::consts::FRAC_PI_2).sin(),
            }
        }
        _ => {
            if elapsed_ms >= point_ms as f64 {
                SceneAudioMix {
                    from: None,
                    to: Some(to),
                    from_gain: 0.0,
                    to_gain: 1.0,
                }
            } else {
                SceneAudioMix {
                    from: Some(from),
                    to: None,
                    from_gain: 1.0,
                    to_gain: 0.0,
                }
            }
        }
    }
}

fn preview_dims(canvas_w: u32, canvas_h: u32, preview: &PreviewConfig) -> (u32, u32) {
    let preview = preview.clamped();
    preview_box_dims(canvas_w, canvas_h, preview.max_width, preview.max_height)
}

fn preview_box_dims(canvas_w: u32, canvas_h: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    let cw = canvas_w.max(2) as f32;
    let ch = canvas_h.max(2) as f32;
    let scale = (max_width as f32 / cw).min(max_height as f32 / ch).min(1.0);
    let w = (cw * scale).round().max(2.0) as u32;
    let h = (ch * scale).round().max(2.0) as u32;
    (w & !1, h & !1)
}

fn web_preview_dims(canvas_w: u32, canvas_h: u32, max: (u32, u32)) -> (u32, u32) {
    preview_box_dims(canvas_w, canvas_h, max.0, max.1)
}

extern "C" fn browser_load_state_callback(user: *mut c_void, state: c_int) {
    if user.is_null() {
        return;
    }
    let shared_cell = unsafe { &*(user as *const RefCell<BrowserShared>) };
    if let Ok(mut gpu) = shared_cell.try_borrow_mut() {
        gpu.load_state = if state == 1 {
            1
        } else if state == 2 {
            2
        } else {
            0
        };
    }
}

extern "C" fn browser_frame_callback(
    user: *mut c_void,
    _web: *mut camerino_web::CamerinoWeb,
    width: c_int,
    height: c_int,
    egl_image: *mut c_void,
    shm_pixels: *const u8,
    stride: c_int,
) {
    if user.is_null() || width <= 0 || height <= 0 {
        return;
    }
    let shared_cell = unsafe { &*(user as *const RefCell<BrowserShared>) };
    let Ok(mut gpu) = shared_cell.try_borrow_mut() else {
        return;
    };
    if !gpu.needed {
        return;
    }
    let w = width as u32;
    let h = height as u32;
    let gl = gpu.gl.clone();
    gl.make_current();
    if gpu.target.width != w || gpu.target.height != h {
        gpu.target.resize(w, h);
    }
    if !egl_image.is_null() {
        if gpu.temp_texture == 0 {
            gpu.temp_texture = gl.texture_create(w, h, &[]);
        }
        if unsafe { gl.texture_bind_egl_image(gpu.temp_texture, egl_image) } {
            gl.bind_target(Some(&gpu.target));
            gl.clear(0.0, 0.0, 0.0, 0.0);
            gl.draw_texture(
                &gpu.target,
                gpu.temp_texture,
                w as f32,
                h as f32,
                0.0,
                0.0,
                w as f32,
                h as f32,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                FLAG_COPY,
                1.0,
            );
        }
    } else if !shm_pixels.is_null() {
        let stride_usize = stride.max((w * 4) as i32) as usize;
        let len = stride_usize * h as usize;
        let pixels = unsafe { std::slice::from_raw_parts(shm_pixels, len) };
        if gpu.temp_texture == 0 || gpu.temp_w != w || gpu.temp_h != h {
            if gpu.temp_texture != 0 {
                gl.texture_destroy(gpu.temp_texture);
            }
            gpu.temp_texture = gl.texture_create(w, h, pixels);
            gpu.temp_w = w;
            gpu.temp_h = h;
        } else {
            gl.texture_update(gpu.temp_texture, w, h, pixels);
        }
        gl.bind_target(Some(&gpu.target));
        gl.clear(0.0, 0.0, 0.0, 0.0);
        gl.draw_texture(
            &gpu.target,
            gpu.temp_texture,
            w as f32,
            h as f32,
            0.0,
            0.0,
            w as f32,
            h as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_COPY | FLAG_SWIZZLE,
            1.0,
        );
    }
    gpu.width = w;
    gpu.height = h;
    gpu.seq = gpu.seq.wrapping_add(1);
}

fn capture_callback_for(
    latest: Arc<Mutex<CaptureLatest>>,
    wanted: Arc<AtomicBool>,
) -> impl Fn(&[u8], u32, u32, i32, u32) + Send + 'static {
    move |data: &[u8], w: u32, h: u32, stride: i32, format_code: u32| {
        if !wanted.load(Ordering::Relaxed) {
            return;
        }
        if format_code == 2 {
            // MJPEG camera frame: decode to RGBA.
            let size = (stride.max(0) as usize).min(data.len());
            if let Some(img) = camerino_render::render_util::decode_image_memory(&data[..size]) {
                let mut guard = latest.lock().unwrap();
                guard.data = img.rgba;
                guard.dma = None;
                guard.width = img.width;
                guard.height = img.height;
                guard.format_code = 1;
                guard.generation = guard.generation.wrapping_add(1);
            }
            return;
        }
        let row_bytes = w as usize * 4;
        let stride_usize = stride.max(row_bytes as i32) as usize;
        let need = row_bytes * h as usize;
        if data.len() < need {
            return;
        }
        let mut guard = latest.lock().unwrap();
        guard.dma = None;
        guard.data.resize(need, 0);
        for y in 0..h as usize {
            let src_off = y * stride_usize;
            if src_off + row_bytes > data.len() {
                break;
            }
            guard.data[y * row_bytes..(y + 1) * row_bytes]
                .copy_from_slice(&data[src_off..src_off + row_bytes]);
        }
        guard.width = w;
        guard.height = h;
        guard.format_code = format_code;
        guard.generation = guard.generation.wrapping_add(1);
    }
}

fn dma_capture_callback_for(
    latest: Arc<Mutex<CaptureLatest>>,
    wanted: Arc<AtomicBool>,
) -> impl Fn(i32, u32, u32, i32, u32, u32, u64) + Send + 'static {
    move |fd: i32, w: u32, h: u32, stride: i32, offset: u32, drm_fourcc: u32, modifier: u64| {
        if !wanted.load(Ordering::Relaxed) {
            return;
        }
        let dup_fd = unsafe { libc::dup(fd) };
        if dup_fd < 0 {
            return;
        }
        // EGL exposes imported DMA-BUF textures with the channel order already
        // resolved, so no shader swizzle is needed.
        let format_code = 1;
        let mut guard = latest.lock().unwrap();
        guard.data.clear();
        guard.dma = Some(DmaBufFrame {
            fd: dup_fd,
            stride: stride.max(w as i32 * 4) as u32,
            offset,
            fourcc: drm_fourcc,
            modifier,
        });
        guard.width = w;
        guard.height = h;
        guard.format_code = format_code;
        guard.generation = guard.generation.wrapping_add(1);
    }
}

impl Engine {
    pub fn capture_status(&self, source_id: &str) -> Option<String> {
        if self
            .profile
            .source(source_id)
            .is_some_and(|source| source.kind.is_audio())
        {
            let channel_id = self
                .profile
                .audio_channels
                .iter()
                .find(|channel| channel.source_id.as_deref() == Some(source_id))
                .map(|channel| channel.id.as_str())?;
            return self
                .audio
                .device_status(channel_id)
                .or_else(|| Some("Device unavailable".to_string()));
        }
        if let Some(rt) = self.sources.get(source_id) {
            return Some(rt.capture_status.clone());
        }
        let source = self.profile.source(source_id)?;
        if source.shuts_down_when_not_visible() {
            Some("Off (not visible)".to_string())
        } else {
            None
        }
    }

    pub fn media_is_playing(&self, source_id: &str) -> Option<bool> {
        let source = self.profile.source(source_id)?;
        if !matches!(source.kind, SourceKind::Media { .. }) {
            return None;
        }
        if let Some(rt) = self.sources.get(source_id) {
            return rt.media.as_ref().map(|m| m.is_playing());
        }
        if source.shuts_down_when_not_visible() {
            return Some(!self.media_paused_sources.contains(source_id));
        }
        None
    }

    pub fn media_pause(&mut self, source_id: &str) {
        let is_media = self
            .profile
            .source(source_id)
            .is_some_and(|source| matches!(source.kind, SourceKind::Media { .. }));
        if !is_media {
            return;
        }
        self.media_paused_sources.insert(source_id.to_string());
        if let Some(m) = self
            .sources
            .get_mut(source_id)
            .and_then(|rt| rt.media.as_mut())
        {
            m.pause();
        }
    }

    pub fn media_resume(&mut self, source_id: &str) {
        self.media_paused_sources.remove(source_id);
        if let Some(m) = self
            .sources
            .get_mut(source_id)
            .and_then(|rt| rt.media.as_mut())
        {
            m.resume();
        }
    }

    pub fn media_restart(&mut self, source_id: &str) {
        self.media_paused_sources.remove(source_id);
        if let Some(m) = self
            .sources
            .get_mut(source_id)
            .and_then(|rt| rt.media.as_mut())
        {
            m.restart();
        }
    }

    pub fn scene_change_pending(&self) -> bool {
        self.pending_scene_change.is_some()
    }

    pub fn pending_scene_id(&self) -> Option<&str> {
        self.pending_scene_change
            .as_ref()
            .map(|pending| pending.target_scene.as_str())
    }

    /// Whether the GUI Preview/Program panes are visible and enabled, so
    /// Sources configured to shut down while hidden can run.
    pub fn set_preview_active(&mut self, active: bool) {
        if self.preview_active == active {
            return;
        }
        self.preview_active = active;
        self.update_source_activity();
        self.mark_preview_dirty();
        self.program_target_fresh = false;
    }

    pub fn browser_reload(&self, source_id: &str) {
        if let Some(b) = self
            .sources
            .get(source_id)
            .and_then(|rt| rt.browser.as_ref())
        {
            b.view.reload();
        }
    }

    pub fn tick(&mut self, now: Instant) {
        self.last_tick = now;
        self.update_source_activity();
        self.poll_browser_clear_data();
        self.poll_recording_error();
        self.poll_portal();
        self.poll_stream(now);
        self.audio.poll_devices();
        self.check_background_errors();

        // Check transition completion and pending Scene changes before
        // uploading frames so newly activated Sources are ready for the first
        // rendered Output frame.
        let transition_done = self.transition.as_ref().is_some_and(|t| t.is_finished(now));
        if transition_done {
            self.finish_transition();
        }
        self.advance_pending_scene_change();
        self.update_audio_scene_mix(now);

        let outputs_active = self.has_active_outputs();
        if outputs_active {
            self.gl.make_current();
            if self.upload_pending_frames() {
                self.mark_preview_dirty();
            }
            self.update_stinger_texture();
        }
        if !outputs_active {
            self.program_target_fresh = false;
            return;
        }
        let mut delivered_this_tick = self.poll_output_converters();
        let profile = self.profile.clone();
        let cw = profile.canvas.width.max(2);
        let ch = profile.canvas.height.max(2);

        // Render the full-resolution program target for outputs.
        if let Some((kind, dir, t, elapsed_ms, point_ms, _duration)) =
            self.transition_render_info(now)
        {
            let (from_id, to_id) = self.transition_scene_ids();
            self.render_transition_scene_pair(&profile, &from_id, &to_id);
            self.composite_transition(kind, dir, t, elapsed_ms, point_ms, cw, ch, 1.0);
            self.program_target_fresh = false;
        } else {
            let program_scene_id = self.program_scene_id.clone();
            if let Some(scene) = profile.scene(&program_scene_id).cloned() {
                self.render_scene(&scene, &self.program_target, 1.0);
            } else {
                self.gl.bind_target(Some(&self.program_target));
                self.gl.clear(0.0, 0.0, 0.0, 1.0);
            }
            self.program_target_fresh = true;
        }

        // Emit frames to active outputs.
        let shared_consumer = self.shared_output_active();
        let mut own_spec: Option<YuvConversionSpec> = None;
        let mut shared_spec: Option<YuvConversionSpec> = None;
        if let Some(rec) = self.recording.as_ref() {
            if let RecordingMode::Own(state) = &rec.mode {
                if !state.is_paused() {
                    own_spec = Some(rec.conversion());
                }
            }
        }
        if shared_consumer {
            if let Some(stream) = self.stream.as_ref() {
                shared_spec = Some(stream.conversion);
            } else if let Some(rec) = self.recording.as_ref() {
                if matches!(&rec.mode, RecordingMode::Shared(state) if !state.paused) {
                    shared_spec = Some(rec.conversion());
                }
            }
        }
        if own_spec.is_some() || shared_spec.is_some() {
            let gl = Rc::clone(&self.gl);
            let mut queued_specs: Vec<YuvConversionSpec> = Vec::new();
            let mut immediate: Vec<(YuvConversionSpec, Arc<VideoFrame>)> = Vec::new();
            for spec in [own_spec, shared_spec].into_iter().flatten() {
                if queued_specs.contains(&spec) {
                    continue;
                }
                queued_specs.push(spec);
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    self.yuv_converters.entry(spec)
                {
                    if let Some(converter) = YuvFrameConverter::new(&gl, spec) {
                        entry.insert(converter);
                    }
                }
                if let Some(converter) = self.yuv_converters.get_mut(&spec) {
                    if let Some(frame) = converter.queue(&gl, &self.program_target) {
                        immediate.push((spec, frame));
                    }
                }
            }
            for (spec, frame) in immediate {
                delivered_this_tick |= self.dispatch_output_frame(&spec, &frame);
            }
        }
        if delivered_this_tick {
            self.output_fps.record(now);
        }
    }
}

fn placement_visible_content_rect(
    rt: &SourceRuntime,
    placement: &SourcePlacement,
    kind: Option<&SourceKind>,
) -> Option<bounds::Rect> {
    let runtime_dims = match &rt.texture {
        SourceTexture::None => return None,
        SourceTexture::Texture {
            texture,
            width,
            height,
            ..
        } => {
            if *texture == 0 {
                return None;
            }
            Some((*width as f32, *height as f32))
        }
        SourceTexture::Browser => {
            let browser = rt.browser.as_ref()?;
            let gpu = browser.shared.try_borrow().ok()?;
            Some((gpu.target.width as f32, gpu.target.height as f32))
        }
    };
    let intrinsic = kind.and_then(|k| bounds::intrinsic_size(k, placement, runtime_dims));
    bounds::placement_geometry(placement, intrinsic).map(|geometry| geometry.visible)
}

#[allow(clippy::too_many_arguments)]
fn draw_placement_shadow(
    gl: &GlEngine,
    target: &GlTarget,
    rect: bounds::Rect,
    radius: f32,
    shadow: &ShadowConfig,
    opacity: f32,
    scale: f32,
    rotation: f32,
    pivot_x: f32,
    pivot_y: f32,
) {
    if !shadow.enabled {
        return;
    }
    let [r, g, b, a] = color_to_rgb(&shadow.color);
    let alpha = (a as f32 / 255.0) * opacity;
    if alpha <= 0.0 {
        return;
    }
    gl.draw_shadow(
        target,
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        radius,
        shadow.kind == ShadowKind::Inner,
        shadow.offset_x,
        shadow.offset_y,
        shadow.blur,
        shadow.spread,
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        alpha,
        scale,
        rotation,
        pivot_x,
        pivot_y,
    );
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(id) = self.recording_sink_id.take() {
            self.audio.remove_output_sink(id);
        }
        if let Some(id) = self.stream.as_mut().and_then(|h| h.audio_sink_id.take()) {
            self.audio.remove_output_sink(id);
        }
        self.recording = None;
        self.stream = None;
        self.output = Box::new(RealOutputBackend::new());
        self.cancel_transition();
        let ids: Vec<String> = self.sources.keys().cloned().collect();
        for id in ids {
            if let Some(rt) = self.sources.remove(&id) {
                self.drop_runtime(rt);
            }
            self.clear_media_audio_ring(&id);
        }
        if self.stinger_texture != 0 {
            self.gl.texture_destroy(self.stinger_texture);
            self.stinger_texture = 0;
        }
        self.audio.shutdown();
    }
}

#[cfg(test)]
mod tests;
