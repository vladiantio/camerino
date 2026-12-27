pub mod aac;
pub mod media;
pub mod mp4;
pub mod output;
pub mod rtmp;
pub mod stinger;
pub mod video_encoder;

use crate::bounds;
use crate::config::{
    AudioChannelKind, CanvasConfig, PreviewConfig, Profile, RecordingConfig, SceneConfig,
    ShadowConfig, ShadowKind, SourceConfig, SourceKind, SourcePlacement,
};
use crate::engine::media::MediaRuntime;
use crate::engine::output::{
    OutputHandle, OutputKind, RecordingSink, SharedVideoEncoder, StreamSinkHandle,
};
use crate::engine::stinger::StingerRuntime;
use camerino_audio::filter::SAMPLE_RATE;
use camerino_audio::mixer::{AudioEngine, AudioRing, SceneAudioMix};
use camerino_capture::portal::{self, PortalEvent, PortalSource, PortalStarted};
use camerino_capture::pw::PwCapture;
use camerino_capture::v4l2 as camera_v4l2;
use camerino_contracts::frame::VideoFrame;
use camerino_model::config::YuvConversionSpec;
use camerino_render::gl::{
    GlEngine, GlTarget, YuvFrameConverter, FLAG_COPY, FLAG_FLIP, FLAG_OPAQUE, FLAG_PREMULT,
    FLAG_SWIZZLE, TARGET_RGB8,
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

impl ActiveTransition {
    fn duration_ms(&self) -> u64 {
        match &self.kind {
            ActiveTransitionKind::Fade { duration_ms } => *duration_ms as u64,
            ActiveTransitionKind::Slide { duration_ms, .. } => *duration_ms as u64,
            ActiveTransitionKind::Stinger { duration_ms, .. } => *duration_ms,
        }
    }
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
    _capture: PwCapture,
    uploaded_generation: u64,
    import_error_logged: bool,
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
        }
    }
}

pub struct RecordingHandle {
    pub kind: OutputKind,
    mode: RecordingMode,
}

enum RecordingMode {
    Own(OutputHandle),
    Shared(SharedRecordingState),
}

struct SharedRecordingState {
    rec: RecordingConfig,
    track_channels: Vec<(String, String)>,
    segment: Option<RecordingSink>,
    started_at: Instant,
    frozen_elapsed: Duration,
}

impl RecordingHandle {
    pub fn is_paused(&self) -> bool {
        match &self.mode {
            RecordingMode::Own(handle) => handle.is_paused(),
            RecordingMode::Shared(state) => state.segment.is_none(),
        }
    }

    pub fn elapsed(&self) -> Duration {
        match &self.mode {
            RecordingMode::Own(handle) => handle.elapsed(),
            RecordingMode::Shared(state) => {
                if state.segment.is_some() {
                    Instant::now().saturating_duration_since(state.started_at)
                } else {
                    state.frozen_elapsed
                }
            }
        }
    }

    pub fn uses_stream_encoder(&self) -> bool {
        matches!(&self.mode, RecordingMode::Shared(_))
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
    started_at: Instant,
    phase: StreamPhase,
    sink: Option<StreamSinkHandle>,
    sink_id: Option<u64>,
    stall_timeout: Duration,
    ladder: Vec<u32>,
    rung: usize,
    audio_bitrate_kbps: u32,
    pressure_since: Option<Instant>,
    stable_since: Option<Instant>,
    adjust_retry_at: Option<Instant>,
}

impl StreamHandle {
    pub fn elapsed(&self) -> Duration {
        Instant::now().saturating_duration_since(self.started_at)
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

pub struct Engine {
    pub profile: Profile,
    preview_config: PreviewConfig,
    preview_target: GlTarget,
    program_target: GlTarget,
    program_preview_target: GlTarget,
    preview_ring: PreviewDmabufRing,
    program_preview_ring: PreviewDmabufRing,
    scene_a: GlTarget,
    scene_b: GlTarget,
    sources: HashMap<String, SourceRuntime>,
    web_engine: Option<WebEngine>,
    pub preview_scene_id: String,
    pub program_scene_id: String,
    transition: Option<ActiveTransition>,
    last_random_kind: Option<String>,
    stinger_texture: u32,
    stinger_tex_w: u32,
    stinger_tex_h: u32,
    stinger_uploaded_generation: u64,
    pub recording: Option<RecordingHandle>,
    pub stream: Option<StreamHandle>,
    shared_encoder: Option<SharedVideoEncoder>,
    recording_sink_id: Option<u64>,
    next_sink_id: u64,
    pub audio: AudioEngine,
    portal_tx: Sender<PortalEvent>,
    portal_rx: Receiver<PortalEvent>,
    pub events: Vec<EngineEvent>,
    pub last_tick: Instant,
    preview_dirty: bool,
    program_target_fresh: bool,
    browser_seen: HashMap<String, u64>,
    output_fps: crate::metrics::OutputFps,
    yuv_converters: HashMap<YuvConversionSpec, YuvFrameConverter>,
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
    let cw = canvas_w.max(2) as f32;
    let ch = canvas_h.max(2) as f32;
    let scale = (preview.max_width as f32 / cw)
        .min(preview.max_height as f32 / ch)
        .min(1.0);
    let w = (cw * scale).round().max(2.0) as u32;
    let h = (ch * scale).round().max(2.0) as u32;
    (w & !1, h & !1)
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
) -> impl Fn(&[u8], u32, u32, i32, u32) + Send + 'static {
    move |data: &[u8], w: u32, h: u32, stride: i32, format_code: u32| {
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
) -> impl Fn(i32, u32, u32, i32, u32, u32, u64) + Send + 'static {
    move |fd: i32, w: u32, h: u32, stride: i32, offset: u32, drm_fourcc: u32, modifier: u64| {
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
    pub fn new(profile: Profile, preview: PreviewConfig) -> Result<Self, String> {
        let render_node = std::env::var("CAMERINO_RENDER_NODE").unwrap_or_else(|_| {
            if std::path::Path::new("/dev/dri/renderD129").exists() {
                "/dev/dri/renderD129".to_string()
            } else {
                "/dev/dri/renderD128".to_string()
            }
        });
        let render_node = render_node.as_str();
        let gl = Rc::new(GlEngine::new(render_node)?);
        gl.make_current();
        let cw = profile.canvas.width.max(2);
        let ch = profile.canvas.height.max(2);
        let preview_config = preview.clamped();
        let (pw, ph) = preview_dims(cw, ch, &preview_config);
        let preview_target = gl.target_new(pw, ph);
        let program_target = gl.target_new(cw, ch);
        let program_preview_target = gl.target_new(pw, ph);
        let preview_ring = PreviewDmabufRing::new(gl.clone(), pw, ph);
        let program_preview_ring = PreviewDmabufRing::new(gl.clone(), pw, ph);
        let scene_a = gl.target_new(cw, ch);
        let scene_b = gl.target_new(cw, ch);
        let (portal_tx, portal_rx) = mpsc::channel();
        let first_scene = profile
            .scenes
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| "scene-1".to_string());
        let audio = AudioEngine::new();
        let mut engine = Self {
            profile: profile.clone(),
            preview_config,
            preview_target,
            program_target,
            program_preview_target,
            preview_ring,
            program_preview_ring,
            scene_a,
            scene_b,
            sources: HashMap::new(),
            web_engine: None,
            preview_scene_id: first_scene.clone(),
            program_scene_id: first_scene,
            transition: None,
            last_random_kind: None,
            stinger_texture: 0,
            stinger_tex_w: 0,
            stinger_tex_h: 0,
            stinger_uploaded_generation: 0,
            recording: None,
            stream: None,
            shared_encoder: None,
            recording_sink_id: None,
            next_sink_id: 1,
            audio,
            portal_tx,
            portal_rx,
            events: Vec::new(),
            last_tick: Instant::now(),
            preview_dirty: true,
            program_target_fresh: false,
            browser_seen: HashMap::new(),
            output_fps: crate::metrics::OutputFps::default(),
            yuv_converters: HashMap::new(),
            gl,
        };
        engine.audio.refresh_defaults();
        engine.apply_profile(&profile);
        Ok(engine)
    }

    pub fn emit(&mut self, event: EngineEvent) {
        self.events.push(event);
    }

    /// Current intrinsic pixel dimensions of a source's texture, when available.
    /// The GUI uses this to show the rendered size of bounded placements.
    pub fn source_dimensions(&self, source_id: &str) -> Option<(f32, f32)> {
        let rt = self.sources.get(source_id)?;
        match &rt.texture {
            SourceTexture::Texture { width, height, .. } if *width > 0 && *height > 0 => {
                Some((*width as f32, *height as f32))
            }
            SourceTexture::Browser => rt.browser.as_ref().and_then(|browser| {
                browser.shared.try_borrow().ok().and_then(|gpu| {
                    if gpu.target.width > 0 && gpu.target.height > 0 {
                        Some((gpu.target.width as f32, gpu.target.height as f32))
                    } else {
                        None
                    }
                })
            }),
            _ => None,
        }
    }

    pub fn ensure_web_engine(&mut self) -> Result<(), String> {
        if self.web_engine.is_none() {
            match WebEngine::init(self.gl.gl_access()) {
                Ok(engine) => self.web_engine = Some(engine),
                Err(e) => {
                    self.emit(EngineEvent::Error(e.clone()));
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn apply_profile(&mut self, profile: &Profile) {
        self.gl.make_current();
        self.profile = profile.clone();
        self.preview_dirty = true;
        self.program_target_fresh = false;
        let cw = profile.canvas.width.max(2);
        let ch = profile.canvas.height.max(2);
        let (pw, ph) = preview_dims(cw, ch, &self.preview_config);
        self.program_target.resize(cw, ch);
        self.scene_a.resize(cw, ch);
        self.scene_b.resize(cw, ch);
        self.preview_target.resize(pw, ph);
        self.program_preview_target.resize(pw, ph);
        self.preview_ring.resize(pw, ph);
        self.program_preview_ring.resize(pw, ph);

        if profile.scenes.is_empty() {
            // Keep at least one scene reference valid; UI prevents deleting the last scene.
        }
        let valid_ids: HashSet<&str> = profile.scenes.iter().map(|s| s.id.as_str()).collect();
        if !valid_ids.contains(self.preview_scene_id.as_str()) {
            if let Some(first) = profile.scenes.first() {
                self.preview_scene_id = first.id.clone();
            }
        }
        if !valid_ids.contains(self.program_scene_id.as_str()) {
            self.program_scene_id = self.preview_scene_id.clone();
        }
        if self.transition.is_some() {
            let invalid = self.transition.as_ref().is_some_and(|t| {
                !valid_ids.contains(t.to_scene.as_str())
                    || !valid_ids.contains(t.from_scene.as_str())
            });
            if invalid {
                self.cancel_transition();
            }
        }
        if !profile.studio_mode
            && self.transition.is_none()
            && self.preview_scene_id != self.program_scene_id
        {
            self.preview_scene_id = self.program_scene_id.clone();
        }
        // Audio channels first so media sources get their rings.
        self.audio.sync_channels(profile);
        self.sync_sources(profile);
        self.update_audio_scene_mix(Instant::now());
        self.apply_camera_controls(profile);
    }

    fn audio_scene_mix(&self, now: Instant) -> SceneAudioMix {
        if let Some((kind, _dir, progress, elapsed_ms, point_ms, _duration)) =
            self.transition_render_info(now)
        {
            let (from, to) = self.transition_scene_ids();
            scene_audio_mix_for_transition(kind, progress, elapsed_ms, point_ms, from, to)
        } else {
            SceneAudioMix {
                from: None,
                to: Some(self.program_scene_id.clone()),
                from_gain: 0.0,
                to_gain: 1.0,
            }
        }
    }

    fn update_audio_scene_mix(&self, now: Instant) {
        self.audio.set_scene_mix(self.audio_scene_mix(now));
    }

    fn apply_camera_controls(&mut self, profile: &Profile) {
        let mut failures = Vec::new();
        for src in &profile.sources {
            let SourceKind::Camera { controls, .. } = &src.kind else {
                continue;
            };
            let Some((device, defaults, previous)) = self.sources.get(&src.id).and_then(|rt| {
                rt.camera_device.as_ref().map(|device| {
                    (
                        device.clone(),
                        rt.camera_defaults.clone(),
                        rt.camera_applied_controls.clone(),
                    )
                })
            }) else {
                continue;
            };
            if &previous == controls {
                continue;
            }
            let mut apply_map = controls.clone();
            for name in previous.keys() {
                if !apply_map.contains_key(name) {
                    if let Some(default) = defaults.get(name) {
                        apply_map.insert(name.clone(), *default);
                    }
                }
            }
            let res = camera_v4l2::apply(&device, &apply_map);
            if let Some(rt) = self.sources.get_mut(&src.id) {
                match res {
                    Ok(()) => {
                        rt.camera_apply_error = None;
                        rt.camera_applied_controls = controls.clone();
                    }
                    Err(e) => {
                        let msg = format!("Camera '{}': {e}", src.name);
                        let is_new = rt.camera_apply_error.as_deref() != Some(msg.as_str());
                        rt.camera_apply_error = Some(msg.clone());
                        if is_new {
                            failures.push(msg);
                        }
                    }
                }
            }
        }
        for msg in failures {
            self.events.push(EngineEvent::Error(msg));
        }
    }

    fn camera_device_path(node_id: u32, node_name: &str) -> Option<String> {
        let nodes = camerino_capture::pw::list_video_sources();
        if !node_name.is_empty() {
            if let Some(node) = nodes.iter().find(|n| n.name_string() == node_name) {
                let path = node.path_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
        if node_id != 0 {
            if let Some(node) = nodes.iter().find(|n| n.id == node_id) {
                let path = node.path_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
        None
    }

    /// Updates the maximum preview box and resizes the preview render targets.
    /// Only affects the UI preview panes, not Canvas or output targets.
    pub fn set_preview_config(&mut self, preview: &PreviewConfig) {
        let preview = preview.clamped();
        if self.preview_config == preview {
            return;
        }
        self.preview_config = preview;
        self.gl.make_current();
        let cw = self.profile.canvas.width.max(2);
        let ch = self.profile.canvas.height.max(2);
        let (pw, ph) = preview_dims(cw, ch, &self.preview_config);
        self.preview_target.resize(pw, ph);
        self.program_preview_target.resize(pw, ph);
        self.preview_ring.resize(pw, ph);
        self.program_preview_ring.resize(pw, ph);
        self.preview_dirty = true;
    }

    fn kind_fingerprint(kind: &SourceKind, canvas: &CanvasConfig) -> String {
        match kind {
            // Restore token updates must not recreate a live portal capture.
            SourceKind::Monitor { .. } => "monitor".to_string(),
            SourceKind::Window { .. } => "window".to_string(),
            // Decode size is capped to the canvas, so recreate on canvas changes.
            SourceKind::Media { .. } => format!(
                "{}@{}x{}",
                serde_json::to_string(kind).unwrap_or_default(),
                canvas.width.max(2),
                canvas.height.max(2)
            ),
            // Camera controls are applied live; only device and format recreate capture.
            SourceKind::Camera {
                node_id,
                node_name,
                format,
                ..
            } => format!("camera:{node_id}:{node_name}:{format:?}"),
            // Muting a browser source is handled live without recreating its web view.
            SourceKind::Browser {
                url,
                css,
                js,
                transparent,
                base_width,
                base_height,
                ..
            } => serde_json::to_string(&SourceKind::Browser {
                url: url.clone(),
                css: css.clone(),
                js: js.clone(),
                transparent: *transparent,
                muted: false,
                base_width: *base_width,
                base_height: *base_height,
            })
            .unwrap_or_default(),
            _ => serde_json::to_string(kind).unwrap_or_default(),
        }
    }

    pub fn reset_for_profile(&mut self, profile: &Profile) {
        self.cancel_transition();
        let ids: Vec<String> = self.sources.keys().cloned().collect();
        for id in ids {
            if let Some(rt) = self.sources.remove(&id) {
                self.drop_runtime(rt);
            }
        }
        self.last_random_kind = None;
        let first = profile
            .scenes
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| "scene-1".to_string());
        self.preview_scene_id = first.clone();
        self.program_scene_id = first;
        self.apply_profile(profile);
    }

    fn sync_sources(&mut self, profile: &Profile) {
        self.gl.make_current();
        let all_sources: Vec<&SourceConfig> = profile
            .sources
            .iter()
            .filter(|source| !source.kind.is_audio())
            .collect();
        let wanted: HashSet<String> = all_sources.iter().map(|s| s.id.clone()).collect();

        let stale: Vec<String> = self
            .sources
            .keys()
            .filter(|id| !wanted.contains(*id))
            .cloned()
            .collect();
        for id in stale {
            if let Some(rt) = self.sources.remove(&id) {
                self.drop_runtime(rt);
            }
        }

        for src in all_sources {
            let fp = Self::kind_fingerprint(&src.kind, &profile.canvas);
            let needs_create = match self.sources.get(&src.id) {
                Some(rt) => rt.fingerprint != fp,
                None => true,
            };
            if needs_create {
                if let Some(old) = self.sources.remove(&src.id) {
                    self.drop_runtime(old);
                }
                let rt = self.create_runtime(src, profile, fp);
                self.sources.insert(src.id.clone(), rt);
                match &src.kind {
                    SourceKind::Monitor { restore_token } => {
                        if let Some(token) = restore_token.as_ref().filter(|t| !t.is_empty()) {
                            self.request_portal(
                                src.id.clone(),
                                PortalSource::Monitor,
                                Some(token.clone()),
                            );
                        }
                    }
                    SourceKind::Window { restore_token } => {
                        if let Some(token) = restore_token.as_ref().filter(|t| !t.is_empty()) {
                            self.request_portal(
                                src.id.clone(),
                                PortalSource::Window,
                                Some(token.clone()),
                            );
                        }
                    }
                    _ => {}
                }
            } else if let Some(rt) = self.sources.get_mut(&src.id) {
                // Browser mute can change without recreating the view.
                if let SourceKind::Browser { muted, .. } = &src.kind {
                    if let Some(browser) = rt.browser.as_mut() {
                        if browser.muted != *muted {
                            browser.view.set_muted(*muted);
                            browser.muted = *muted;
                        }
                    }
                }
            }
        }
    }

    fn drop_runtime(&mut self, mut rt: SourceRuntime) {
        if let Some(stop) = rt.portal_stop.take() {
            let _ = stop.send(());
        }
        rt.capture = None;
        rt.media = None;
        if let Some(browser) = rt.browser.take() {
            drop(browser.view);
            drop(browser.shared);
        }
        if let SourceTexture::Texture { texture, .. } = rt.texture {
            self.gl.texture_destroy(texture);
        }
        rt.texture = SourceTexture::None;
    }

    fn create_runtime(
        &mut self,
        src: &SourceConfig,
        profile: &Profile,
        fingerprint: String,
    ) -> SourceRuntime {
        let mut rt = SourceRuntime::empty(fingerprint);
        self.gl.make_current();
        match &src.kind {
            SourceKind::SolidColor { color } => {
                let rgba = color_to_rgb(color);
                let tex = self.gl.texture_create(1, 1, &rgba);
                rt.texture = SourceTexture::Texture {
                    texture: tex,
                    width: 1,
                    height: 1,
                    flags: 0,
                };
            }
            SourceKind::Text {
                text,
                font_family,
                font_size,
                color,
                max_width,
            } => {
                if let Some(rendered) =
                    render_text(text, font_family, *font_size, color, *max_width)
                {
                    let tex = self.gl.texture_create(
                        rendered.width,
                        rendered.height,
                        &rendered.bgra_premultiplied,
                    );
                    rt.texture = SourceTexture::Texture {
                        texture: tex,
                        width: rendered.width,
                        height: rendered.height,
                        flags: FLAG_SWIZZLE | FLAG_PREMULT,
                    };
                } else {
                    rt.texture = SourceTexture::None;
                }
            }
            SourceKind::Image { path } => {
                if let Some(img) = load_image(path) {
                    let tex = self.gl.texture_create(img.width, img.height, &img.rgba);
                    rt.texture = SourceTexture::Texture {
                        texture: tex,
                        width: img.width,
                        height: img.height,
                        flags: 0,
                    };
                } else if !path.is_empty() {
                    self.emit(EngineEvent::Error(format!("Failed to load image: {path}")));
                }
            }
            SourceKind::Media {
                path,
                loop_playback,
            } => {
                let channel_id = profile
                    .audio_channels
                    .iter()
                    .find(|c| {
                        c.kind == AudioChannelKind::Media
                            && c.source_id.as_deref() == Some(src.id.as_str())
                    })
                    .map(|c| c.id.clone());
                let ring = channel_id.and_then(|cid| self.audio.ring_for_channel(&cid));
                if !path.is_empty() {
                    match MediaRuntime::new(
                        src.id.clone(),
                        path.clone(),
                        *loop_playback,
                        ring,
                        profile.canvas.width.max(2),
                        profile.canvas.height.max(2),
                    ) {
                        Ok(media) => rt.media = Some(media),
                        Err(e) => self.emit(EngineEvent::Error(format!(
                            "Media source '{}': {e}",
                            src.name
                        ))),
                    }
                }
            }
            SourceKind::Browser {
                url,
                css,
                js,
                transparent,
                muted,
                base_width,
                base_height,
            } => {
                if self.ensure_web_engine().is_ok() {
                    self.gl.make_current();
                    let w = (*base_width).max(16);
                    let h = (*base_height).max(16);
                    let target = self.gl.target_new(w, h);
                    let shared = Rc::new(RefCell::new(BrowserShared {
                        target,
                        gl: self.gl.clone(),
                        temp_texture: 0,
                        temp_w: 0,
                        temp_h: 0,
                        width: w,
                        height: h,
                        seq: 0,
                    }));
                    let shared_ptr = Rc::as_ptr(&shared) as *mut c_void;
                    match unsafe {
                        WebView::new(
                            url,
                            w,
                            h,
                            *transparent,
                            css,
                            js,
                            *muted,
                            browser_frame_callback,
                            shared_ptr,
                        )
                    } {
                        Some(view) => {
                            rt.browser = Some(BrowserRuntime {
                                view,
                                shared,
                                muted: *muted,
                            });
                            rt.texture = SourceTexture::Browser;
                        }
                        None => {
                            self.emit(EngineEvent::Error(format!(
                                "Failed to create browser source '{}'",
                                src.name
                            )));
                        }
                    }
                }
            }
            SourceKind::Camera {
                node_id,
                node_name,
                format,
                ..
            } => {
                rt.capture_status = if *node_id == 0 && node_name.is_empty() {
                    "No camera selected".to_string()
                } else {
                    format!("Starting camera {node_name}...")
                };
                if *node_id != 0 || !node_name.is_empty() {
                    let (target_id, target_object) = if !node_name.is_empty() {
                        (None, node_name.clone())
                    } else {
                        (Some(*node_id), String::new())
                    };
                    let device_path = Self::camera_device_path(*node_id, node_name);
                    rt.camera_device = device_path.clone();
                    let capabilities = device_path
                        .as_deref()
                        .and_then(|device| camera_v4l2::query(device).ok());
                    if let Some(caps) = &capabilities {
                        rt.camera_defaults = caps
                            .controls
                            .iter()
                            .map(|c| (c.name.clone(), c.default_value))
                            .collect();
                    }
                    let mut fixed_format = format.map(|f| (f.width, f.height, f.fps));
                    if let (Some(caps), Some(f)) = (capabilities.as_ref(), format) {
                        if !caps.supports_format(f.width, f.height, f.fps) {
                            fixed_format = None;
                            self.emit(EngineEvent::Info(format!(
                                "Camera '{}' does not support {}×{} @ {} fps; using Auto format",
                                src.name, f.width, f.height, f.fps
                            )));
                        }
                    }
                    match self.create_capture(target_id, &target_object, None, fixed_format) {
                        Ok(capture) => {
                            rt.capture = Some(capture);
                            rt.capture_status = "Capturing".to_string();
                        }
                        Err(e) => {
                            self.emit(EngineEvent::Error(format!(
                                "Capture failed for '{}': {e}",
                                src.name
                            )));
                            rt.capture_status = format!("Capture error: {e}");
                        }
                    }
                }
            }
            SourceKind::Monitor { restore_token } => {
                rt.token = restore_token.clone();
                rt.capture_status = "No monitor selected".to_string();
            }
            SourceKind::Window { restore_token } => {
                rt.token = restore_token.clone();
                rt.capture_status = "No window selected".to_string();
            }
            SourceKind::AudioInput { .. } | SourceKind::AudioOutput { .. } => {}
        }
        rt
    }

    pub fn request_portal(
        &mut self,
        source_id: String,
        kind: PortalSource,
        restore_token: Option<String>,
    ) {
        if let Some(rt) = self.sources.get_mut(&source_id) {
            if let Some(stop) = rt.portal_stop.take() {
                let _ = stop.send(());
            }
            rt.capture = None;
            rt.token = restore_token.clone();
            rt.capture_status = "Selecting source…".to_string();
        } else {
            self.emit(EngineEvent::Error("Source not found".to_string()));
            return;
        }
        portal::request_screencast(kind, restore_token, source_id, self.portal_tx.clone());
    }

    pub fn select_portal_source(&mut self, source_id: &str) -> Result<(), String> {
        let Some(src) = self.profile.source(source_id) else {
            return Err("Source not found".to_string());
        };
        let kind = match src.kind {
            SourceKind::Monitor { .. } => PortalSource::Monitor,
            SourceKind::Window { .. } => PortalSource::Window,
            _ => return Err("Source is not a Monitor or Window".to_string()),
        };
        self.request_portal(source_id.to_string(), kind, None);
        Ok(())
    }

    fn create_capture(
        &mut self,
        target_id: Option<u32>,
        target_object: &str,
        remote_fd: Option<i32>,
        fixed_format: Option<(u32, u32, u32)>,
    ) -> Result<CaptureRuntime, String> {
        let latest = Arc::new(Mutex::new(CaptureLatest {
            data: Vec::new(),
            dma: None,
            width: 0,
            height: 0,
            format_code: 0,
            generation: 0,
        }));
        let hint_w = self.profile.canvas.width.max(640);
        let hint_h = self.profile.canvas.height.max(360);
        let cb_latest = latest.clone();
        let dma_latest = latest.clone();
        let modifiers = self.gl.dmabuf_modifiers(0x34325258); // DRM_FORMAT_XRGB8888 (SPA BGRx)
        let capture = PwCapture::start(
            remote_fd,
            target_id,
            target_object,
            &modifiers,
            hint_w,
            hint_h,
            fixed_format,
            capture_callback_for(cb_latest),
            dma_capture_callback_for(dma_latest),
        )?;
        Ok(CaptureRuntime {
            latest,
            _capture: capture,
            uploaded_generation: 0,
            import_error_logged: false,
        })
    }

    fn start_capture_for(
        &mut self,
        src: &SourceConfig,
        target_id: Option<u32>,
        target_object: &str,
        remote_fd: Option<i32>,
    ) {
        match self.create_capture(target_id, target_object, remote_fd, None) {
            Ok(capture) => {
                if let Some(rt) = self.sources.get_mut(&src.id) {
                    rt.capture = Some(capture);
                    rt.capture_status = "Capturing".to_string();
                }
            }
            Err(e) => {
                self.emit(EngineEvent::Error(format!(
                    "Capture failed for '{}': {e}",
                    src.name
                )));
                if let Some(rt) = self.sources.get_mut(&src.id) {
                    rt.capture_status = format!("Capture error: {e}");
                }
            }
        }
    }

    fn poll_portal(&mut self) {
        loop {
            let event = match self.portal_rx.try_recv() {
                Ok(e) => e,
                Err(_) => break,
            };
            match event {
                PortalEvent::Finished { user_id, result } => match result {
                    Ok(started) => self.handle_portal_started(user_id, started),
                    Err(e) => {
                        let mut clear_token = false;
                        if let Some(rt) = self.sources.get_mut(&user_id) {
                            let had_token = rt.token.is_some();
                            rt.capture_status = format!("Selection failed: {e}");
                            if had_token {
                                rt.token = None;
                                clear_token = true;
                            }
                        }
                        if clear_token {
                            self.events.push(EngineEvent::SourceToken {
                                source_id: user_id.clone(),
                                token: None,
                            });
                        }
                        self.emit(EngineEvent::Error(format!(
                            "Screen capture selection failed: {e}"
                        )));
                    }
                },
            }
        }
    }

    fn handle_portal_started(&mut self, source_id: String, started: PortalStarted) {
        let Some(src) = self.profile.source(&source_id).cloned() else {
            let _ = started.session_stop.send(());
            return;
        };
        let PortalStarted {
            fd,
            node_id,
            serial,
            width,
            height,
            restore_token,
            session_stop,
        } = started;
        if let Some(rt) = self.sources.get_mut(&source_id) {
            rt.token = restore_token.clone();
            rt.portal_stop = Some(session_stop);
        }
        let fd_raw = {
            use std::os::fd::AsRawFd;
            fd.as_raw_fd()
        };
        let (target_id, target_object) = match serial {
            Some(serial) => (None, serial.to_string()),
            None => (Some(node_id), String::new()),
        };
        self.start_capture_for(&src, target_id, &target_object, Some(fd_raw));
        drop(fd);
        if restore_token.is_some() {
            self.events.push(EngineEvent::SourceToken {
                source_id,
                token: restore_token,
            });
        } else {
            self.emit(EngineEvent::Info(format!(
                "Capture started ({}×{})",
                width, height
            )));
        }
    }

    fn transition_spec_from_selected(&mut self) -> TransitionSpec {
        let sel = self.profile.transitions.selected.trim().to_string();
        let spec = self.spec_for_name(&sel);
        if sel == "random" {
            self.random_spec()
        } else {
            spec
        }
    }

    fn spec_for_name(&self, name: &str) -> TransitionSpec {
        let t = &self.profile.transitions;
        match name {
            "cut" => TransitionSpec::Cut,
            "fade" => TransitionSpec::Fade {
                duration_ms: t.fade_duration_ms,
            },
            "slide_left" => TransitionSpec::Slide {
                dir: SlideDir::Left,
                duration_ms: t.slide_duration_ms,
            },
            "slide_right" => TransitionSpec::Slide {
                dir: SlideDir::Right,
                duration_ms: t.slide_duration_ms,
            },
            "slide_up" => TransitionSpec::Slide {
                dir: SlideDir::Up,
                duration_ms: t.slide_duration_ms,
            },
            "slide_down" => TransitionSpec::Slide {
                dir: SlideDir::Down,
                duration_ms: t.slide_duration_ms,
            },
            "stinger" => TransitionSpec::Stinger {
                path: t.stinger_path.clone(),
                point_ms: t.stinger_transition_point_ms as u64,
                audio: t.stinger_audio,
            },
            _ => TransitionSpec::Fade {
                duration_ms: t.fade_duration_ms,
            },
        }
    }

    fn random_spec(&mut self) -> TransitionSpec {
        let mut names = vec![
            "fade",
            "slide_left",
            "slide_right",
            "slide_up",
            "slide_down",
        ];
        let t = &self.profile.transitions;
        if !t.stinger_path.trim().is_empty() {
            names.push("stinger");
        }
        let candidates: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| Some(*n) != self.last_random_kind.as_deref())
            .collect();
        let pool = if candidates.is_empty() {
            names.clone()
        } else {
            candidates
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0);
        let idx = nanos % pool.len();
        let chosen = pool[idx];
        self.last_random_kind = Some(chosen.to_string());
        self.spec_for_name(chosen)
    }

    pub fn select_scene_preview(&mut self, scene_id: &str) -> Result<(), String> {
        if self.profile.scene(scene_id).is_none() {
            return Err("Scene not found".to_string());
        }
        if self.profile.studio_mode {
            self.preview_dirty = true;
            self.preview_scene_id = scene_id.to_string();
            return Ok(());
        }
        if self
            .transition
            .as_ref()
            .is_some_and(|t| t.to_scene == scene_id)
        {
            return Ok(());
        }
        if self.transition.is_none() && scene_id == self.program_scene_id {
            return Ok(());
        }
        self.preview_dirty = true;
        self.preview_scene_id = scene_id.to_string();
        self.take_transition()
    }

    fn resolve_scene_name(&self, target: &str) -> Option<String> {
        self.profile
            .scenes
            .iter()
            .find(|s| s.name == target || s.id == target)
            .map(|s| s.id.clone())
    }

    fn offset_scene(&self, base: &str, delta: isize) -> Option<String> {
        let n = self.profile.scenes.len();
        if n == 0 {
            return None;
        }
        let idx = self
            .profile
            .scenes
            .iter()
            .position(|s| s.id == base)
            .unwrap_or(0) as isize;
        let next = ((idx + delta) % n as isize + n as isize) % n as isize;
        Some(self.profile.scenes[next as usize].id.clone())
    }

    /// Scene switch via CLI/GUI action; resolves name/next/prev and performs cut/transition.
    pub fn scene_change(&mut self, target: &str, cut: bool) -> Result<String, String> {
        let base = if self.profile.studio_mode || self.transition.is_some() {
            self.preview_scene_id.clone()
        } else {
            self.program_scene_id.clone()
        };
        let resolved = match target {
            "next" => self.offset_scene(&base, 1),
            "prev" => self.offset_scene(&base, -1),
            other => self.resolve_scene_name(other),
        }
        .ok_or_else(|| format!("Scene not found: {target}"))?;
        let name = self
            .profile
            .scene(&resolved)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| resolved.clone());
        if self.profile.studio_mode {
            self.preview_scene_id = resolved.clone();
            if cut {
                self.cut_to(&resolved);
            } else {
                self.take_transition()?;
            }
        } else {
            if self
                .transition
                .as_ref()
                .is_some_and(|t| t.to_scene == resolved)
            {
                if cut {
                    self.cut_to(&resolved);
                }
                return Ok(name);
            }
            if !cut && self.transition.is_none() && resolved == self.program_scene_id {
                return Ok(name);
            }
            self.preview_scene_id = resolved.clone();
            if cut {
                self.cut_to(&resolved);
            } else {
                self.take_transition()?;
            }
        }
        Ok(name)
    }

    fn cut_to(&mut self, scene_id: &str) {
        self.preview_dirty = true;
        self.program_target_fresh = false;
        self.cancel_transition();
        self.program_scene_id = scene_id.to_string();
        self.preview_scene_id = scene_id.to_string();
        self.update_audio_scene_mix(Instant::now());
    }

    pub fn cut_to_preview(&mut self) {
        let id = self.preview_scene_id.clone();
        self.cut_to(&id);
    }

    pub fn transition_active(&self) -> bool {
        self.transition.is_some()
    }

    pub fn cancel_transition(&mut self) {
        self.preview_dirty = true;
        self.program_target_fresh = false;
        if let Some(t) = self.transition.take() {
            if let ActiveTransitionKind::Stinger { mut runtime, .. } = t.kind {
                runtime.stop();
            }
        }
        self.audio.set_stinger_ring(None);
        if self.stinger_texture != 0 {
            self.gl.texture_destroy(self.stinger_texture);
            self.stinger_texture = 0;
            self.stinger_tex_w = 0;
            self.stinger_tex_h = 0;
            self.stinger_uploaded_generation = 0;
        }
        self.update_audio_scene_mix(Instant::now());
    }

    pub fn take_transition(&mut self) -> Result<(), String> {
        if self.preview_scene_id == self.program_scene_id && self.transition.is_none() {
            return Ok(());
        }
        // Finish any in-flight transition first so the new one starts from a settled scene.
        if self.transition.is_some() {
            self.finish_transition();
        }
        if !self.profile.studio_mode && self.preview_scene_id == self.program_scene_id {
            return Ok(());
        }
        let spec = self.transition_spec_from_selected();
        let result = self.apply_transition_spec(spec);
        if result.is_err() && !self.profile.studio_mode {
            self.preview_scene_id = self.program_scene_id.clone();
            self.preview_dirty = true;
        }
        result
    }

    fn apply_transition_spec(&mut self, spec: TransitionSpec) -> Result<(), String> {
        self.preview_dirty = true;
        let from = self.program_scene_id.clone();
        let to = self.preview_scene_id.clone();
        match spec {
            TransitionSpec::Cut => {
                self.cut_to(&to);
            }
            TransitionSpec::Fade { duration_ms } => {
                if duration_ms == 0 {
                    self.cut_to(&to);
                } else {
                    self.cancel_transition();
                    self.transition = Some(ActiveTransition {
                        from_scene: from,
                        to_scene: to,
                        kind: ActiveTransitionKind::Fade { duration_ms },
                        started: Instant::now(),
                    });
                }
            }
            TransitionSpec::Slide { dir, duration_ms } => {
                if duration_ms == 0 {
                    self.cut_to(&to);
                } else {
                    self.cancel_transition();
                    self.transition = Some(ActiveTransition {
                        from_scene: from,
                        to_scene: to,
                        kind: ActiveTransitionKind::Slide { dir, duration_ms },
                        started: Instant::now(),
                    });
                }
            }
            TransitionSpec::Stinger {
                path,
                point_ms,
                audio,
            } => {
                let cw = self.profile.canvas.width.max(2);
                let ch = self.profile.canvas.height.max(2);
                self.cancel_transition();
                let ring = Arc::new(AudioRing::new(SAMPLE_RATE as usize * 2));
                match StingerRuntime::new(
                    path,
                    cw,
                    ch,
                    point_ms,
                    audio,
                    if audio { Some(ring.clone()) } else { None },
                ) {
                    Ok(runtime) => {
                        if audio {
                            self.audio.set_stinger_ring(Some(ring));
                        }
                        let duration_ms = runtime.duration_ms;
                        let point_ms = runtime.transition_point_ms;
                        self.transition = Some(ActiveTransition {
                            from_scene: from,
                            to_scene: to,
                            kind: ActiveTransitionKind::Stinger {
                                runtime,
                                point_ms,
                                duration_ms,
                            },
                            started: Instant::now(),
                        });
                    }
                    Err(e) => {
                        self.emit(EngineEvent::Error(format!(
                            "Stinger transition failed: {e}"
                        )));
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
    }

    fn finish_transition(&mut self) {
        self.preview_dirty = true;
        self.program_target_fresh = false;
        if let Some(t) = self.transition.take() {
            self.program_scene_id = t.to_scene;
            if let ActiveTransitionKind::Stinger { mut runtime, .. } = t.kind {
                runtime.stop();
            }
        }
        self.audio.set_stinger_ring(None);
        if self.stinger_texture != 0 {
            self.gl.texture_destroy(self.stinger_texture);
            self.stinger_texture = 0;
            self.stinger_tex_w = 0;
            self.stinger_tex_h = 0;
            self.stinger_uploaded_generation = 0;
        }
        self.update_audio_scene_mix(Instant::now());
    }

    pub fn has_active_outputs(&self) -> bool {
        self.recording.is_some() || self.stream.is_some()
    }

    /// Frames per second actually rendered and handed to active outputs over
    /// the last second (not the configured Canvas FPS).
    pub fn measured_output_fps(&self, now: Instant) -> f64 {
        self.output_fps.measured(now)
    }

    fn shared_output_active(&self) -> bool {
        self.stream.is_some()
            || matches!(
                &self.recording,
                Some(RecordingHandle {
                    mode: RecordingMode::Shared(state),
                    ..
                }) if state.segment.is_some()
            )
    }

    fn dispatch_output_frame(&self, spec: &YuvConversionSpec, frame: &Arc<VideoFrame>) -> bool {
        let mut delivered = false;
        if let Some(RecordingHandle {
            mode: RecordingMode::Own(handle),
            ..
        }) = self.recording.as_ref()
        {
            if !handle.is_paused() && handle.conversion == *spec {
                handle.send_video(frame.clone());
                delivered = true;
            }
        }
        if let Some(encoder) = self.shared_encoder.as_ref() {
            if self.shared_output_active() && encoder.spec().conversion() == *spec {
                encoder.send_video(frame.clone());
                delivered = true;
            }
        }
        delivered
    }

    fn poll_output_converters(&mut self) -> bool {
        let gl = Rc::clone(&self.gl);
        let mut ready: Vec<(YuvConversionSpec, Arc<VideoFrame>)> = Vec::new();
        for (spec, converter) in self.yuv_converters.iter_mut() {
            for frame in converter.poll_ready(&gl) {
                ready.push((*spec, frame));
            }
        }
        let mut delivered = false;
        for (spec, frame) in ready {
            delivered |= self.dispatch_output_frame(&spec, &frame);
        }
        delivered
    }

    fn flush_output_converters(&mut self, specs: &[YuvConversionSpec]) -> bool {
        let gl = Rc::clone(&self.gl);
        let mut ready: Vec<(YuvConversionSpec, Arc<VideoFrame>)> = Vec::new();
        for (spec, converter) in self.yuv_converters.iter_mut() {
            if specs.contains(spec) {
                for frame in converter.flush(&gl, OUTPUT_READBACK_FLUSH_TIMEOUT) {
                    ready.push((*spec, frame));
                }
            }
        }
        let mut delivered = false;
        for (spec, frame) in ready {
            delivered |= self.dispatch_output_frame(&spec, &frame);
        }
        delivered
    }

    fn clear_output_converters_if_idle(&mut self) {
        if !self.has_active_outputs() {
            self.yuv_converters.clear();
        }
    }

    fn recording_track_senders(
        track_channels: &[(String, String)],
        audio_txs: &[Sender<Vec<f32>>],
    ) -> Vec<(String, Sender<Vec<f32>>)> {
        track_channels
            .iter()
            .zip(audio_txs.iter().skip(1))
            .map(|((id, _), tx)| (id.clone(), tx.clone()))
            .collect()
    }

    fn recording_uses_shared_output(&self) -> bool {
        matches!(
            &self.recording,
            Some(RecordingHandle {
                mode: RecordingMode::Shared(_),
                ..
            })
        )
    }

    fn recording_suspends_adaptation(&self) -> bool {
        match &self.recording {
            Some(RecordingHandle {
                mode: RecordingMode::Shared(state),
                ..
            }) => state.segment.is_some() && !self.profile.recording.split_on_stream_bitrate_change,
            _ => false,
        }
    }

    fn active_shared_recording_params(&self) -> Option<(RecordingConfig, Vec<(String, String)>)> {
        match &self.recording {
            Some(RecordingHandle {
                mode: RecordingMode::Shared(state),
                ..
            }) if state.segment.is_some() => {
                Some((state.rec.clone(), state.track_channels.clone()))
            }
            _ => None,
        }
    }

    fn open_shared_recording_segment(
        next_sink_id: &mut u64,
        audio: &AudioEngine,
        recording_sink_id: &mut Option<u64>,
        rec_cfg: &RecordingConfig,
        track_channels: &[(String, String)],
        encoder: &SharedVideoEncoder,
    ) -> Result<RecordingSink, String> {
        let sink_id = *next_sink_id;
        *next_sink_id += 1;
        let sink = output::start_shared_recording_sink(
            rec_cfg,
            track_channels.to_vec(),
            encoder,
            sink_id,
        )?;
        let Some(mixed) = sink.audio_txs.first().cloned() else {
            sink.stop(encoder);
            return Err("Recording audio pipeline missing".to_string());
        };
        let track_senders = Self::recording_track_senders(track_channels, &sink.audio_txs);
        audio.add_output_sink(sink_id, mixed, track_senders);
        *recording_sink_id = Some(sink_id);
        Ok(sink)
    }

    fn close_shared_recording_segment(&mut self, encoder: &SharedVideoEncoder) -> Option<PathBuf> {
        let taken = {
            let rec = self.recording.as_mut()?;
            let RecordingMode::Shared(state) = &mut rec.mode else {
                return None;
            };
            let segment = state.segment.take()?;
            state.frozen_elapsed = Instant::now().saturating_duration_since(state.started_at);
            let path = segment.path.clone();
            rec.kind = OutputKind::Recording { path: path.clone() };
            Some((segment, path))
        };
        if let Some((segment, path)) = taken {
            if let Some(id) = self.recording_sink_id.take() {
                self.audio.remove_output_sink(id);
            }
            segment.stop(encoder);
            Some(path)
        } else {
            None
        }
    }

    fn stop_shared_encoder(&mut self) {
        if let Some(encoder) = self.shared_encoder.take() {
            encoder.stop();
        }
    }

    pub fn start_recording(&mut self) -> Result<PathBuf, String> {
        if self.recording.is_some() {
            return Err("Already recording".to_string());
        }
        let tracks: Vec<(String, String)> = self
            .profile
            .audio_channels
            .iter()
            .map(|c| (c.id.clone(), c.name.clone()))
            .collect();
        if self.profile.recording.use_stream_encoder && self.stream.is_some() {
            let rec_cfg = self.profile.recording.clone();
            let sink_id = self.next_sink_id;
            self.next_sink_id += 1;
            let sink = {
                let encoder = self
                    .shared_encoder
                    .as_ref()
                    .ok_or_else(|| "Shared encoder unavailable".to_string())?;
                output::start_shared_recording_sink(&rec_cfg, tracks.clone(), encoder, sink_id)?
            };
            let path = sink.path.clone();
            let Some(mixed) = sink.audio_txs.first().cloned() else {
                if let Some(encoder) = self.shared_encoder.as_ref() {
                    sink.stop(encoder);
                }
                return Err("Recording audio pipeline missing".to_string());
            };
            let track_senders = Self::recording_track_senders(&tracks, &sink.audio_txs);
            self.audio.add_output_sink(sink_id, mixed, track_senders);
            self.recording_sink_id = Some(sink_id);
            self.recording = Some(RecordingHandle {
                kind: OutputKind::Recording { path: path.clone() },
                mode: RecordingMode::Shared(SharedRecordingState {
                    rec: rec_cfg,
                    track_channels: tracks,
                    segment: Some(sink),
                    started_at: Instant::now(),
                    frozen_elapsed: Duration::ZERO,
                }),
            });
            return Ok(path);
        }
        let handle = output::start_recording(&self.profile, tracks.clone())?;
        let Some(mixed) = handle.audio_txs.first().cloned() else {
            return Err("Recording audio pipeline missing".to_string());
        };
        let track_senders = Self::recording_track_senders(&tracks, &handle.audio_txs);
        let sink_id = self.next_sink_id;
        self.next_sink_id += 1;
        self.audio.add_output_sink(sink_id, mixed, track_senders);
        self.recording_sink_id = Some(sink_id);
        let OutputKind::Recording { path } = &handle.kind;
        let path = path.clone();
        self.recording = Some(RecordingHandle {
            kind: OutputKind::Recording { path: path.clone() },
            mode: RecordingMode::Own(handle),
        });
        Ok(path)
    }

    fn poll_recording_error(&mut self) {
        let error = match &self.recording {
            Some(RecordingHandle {
                mode: RecordingMode::Own(handle),
                ..
            }) => handle.error(),
            Some(RecordingHandle {
                mode: RecordingMode::Shared(state),
                ..
            }) => state.segment.as_ref().and_then(|segment| segment.error()),
            None => None,
        };
        let Some(error) = error else {
            return;
        };
        let Some(handle) = self.recording.take() else {
            return;
        };
        match handle.mode {
            RecordingMode::Own(own) => {
                if let Some(id) = self.recording_sink_id.take() {
                    self.audio.remove_output_sink(id);
                }
                own.stop();
            }
            RecordingMode::Shared(mut state) => {
                if let Some(id) = self.recording_sink_id.take() {
                    self.audio.remove_output_sink(id);
                }
                if let Some(segment) = state.segment.take() {
                    if let Some(encoder) = self.shared_encoder.as_ref() {
                        segment.stop(encoder);
                    }
                }
                if self.stream.is_none() {
                    self.stop_shared_encoder();
                }
            }
        }
        self.clear_output_converters_if_idle();
        self.emit(EngineEvent::Error(format!("Recording failed: {error}")));
    }

    pub fn stop_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(rec_spec) = self.recording.as_ref().and_then(|rec| match &rec.mode {
            RecordingMode::Own(handle) => Some(handle.conversion),
            RecordingMode::Shared(_) => self
                .shared_encoder
                .as_ref()
                .map(|encoder| encoder.spec().conversion()),
        }) else {
            return Err("Not recording".to_string());
        };
        self.flush_output_converters(&[rec_spec]);
        let Some(handle) = self.recording.take() else {
            return Err("Not recording".to_string());
        };
        let result = match handle.mode {
            RecordingMode::Own(own) => {
                if let Some(id) = self.recording_sink_id.take() {
                    self.audio.remove_output_sink(id);
                }
                let OutputKind::Recording { path } = &own.kind;
                let path = path.clone();
                own.stop();
                self.emit(EngineEvent::RecordingSaved(path.clone()));
                Ok(Some(path))
            }
            RecordingMode::Shared(mut state) => {
                if let Some(segment) = state.segment.take() {
                    if let Some(id) = self.recording_sink_id.take() {
                        self.audio.remove_output_sink(id);
                    }
                    let path = segment.path.clone();
                    if self.stream.is_none() {
                        if let Some(mut encoder) = self.shared_encoder.take() {
                            encoder.finish();
                            segment.stop(&encoder);
                        }
                    } else if let Some(encoder) = self.shared_encoder.as_ref() {
                        segment.stop(encoder);
                    }
                    self.emit(EngineEvent::RecordingSaved(path.clone()));
                    Ok(Some(path))
                } else {
                    if self.stream.is_none() {
                        self.stop_shared_encoder();
                    }
                    Ok(None)
                }
            }
        };
        self.clear_output_converters_if_idle();
        result
    }

    pub fn pause_recording(&mut self) -> Result<(), String> {
        let Some(rec_spec) = self.recording.as_ref().and_then(|rec| match &rec.mode {
            RecordingMode::Own(handle) => Some(handle.conversion),
            RecordingMode::Shared(_) => self
                .shared_encoder
                .as_ref()
                .map(|encoder| encoder.spec().conversion()),
        }) else {
            return Err("Not recording".to_string());
        };
        self.flush_output_converters(&[rec_spec]);
        let Some(rec) = self.recording.as_mut() else {
            return Err("Not recording".to_string());
        };
        if let RecordingMode::Own(handle) = &mut rec.mode {
            handle.pause();
            return Ok(());
        }
        let taken = {
            let RecordingMode::Shared(state) = &mut rec.mode else {
                unreachable!();
            };
            if let Some(segment) = state.segment.take() {
                state.frozen_elapsed = Instant::now().saturating_duration_since(state.started_at);
                let path = segment.path.clone();
                Some((segment, path))
            } else {
                None
            }
        };
        if let Some((segment, path)) = taken {
            rec.kind = OutputKind::Recording { path: path.clone() };
            if let Some(id) = self.recording_sink_id.take() {
                self.audio.remove_output_sink(id);
            }
            if let Some(encoder) = self.shared_encoder.as_ref() {
                segment.stop(encoder);
            }
            self.emit(EngineEvent::RecordingSaved(path));
        }
        Ok(())
    }

    pub fn resume_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(rec) = self.recording.as_mut() else {
            return Err("Not recording".to_string());
        };
        match &mut rec.mode {
            RecordingMode::Own(handle) => {
                handle.resume();
                return Ok(None);
            }
            RecordingMode::Shared(state) => {
                if state.segment.is_some() {
                    return Ok(None);
                }
            }
        }
        let (rec_cfg, track_channels) = {
            let rec = self.recording.as_ref().unwrap();
            let RecordingMode::Shared(state) = &rec.mode else {
                unreachable!();
            };
            (state.rec.clone(), state.track_channels.clone())
        };
        let sink_id = self.next_sink_id;
        self.next_sink_id += 1;
        let sink = {
            let encoder = self
                .shared_encoder
                .as_ref()
                .ok_or_else(|| "Shared encoder unavailable".to_string())?;
            output::start_shared_recording_sink(&rec_cfg, track_channels.clone(), encoder, sink_id)?
        };
        let path = sink.path.clone();
        let Some(mixed) = sink.audio_txs.first().cloned() else {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.stop(encoder);
            }
            return Err("Recording audio pipeline missing".to_string());
        };
        let track_senders = Self::recording_track_senders(&track_channels, &sink.audio_txs);
        self.audio.add_output_sink(sink_id, mixed, track_senders);
        self.recording_sink_id = Some(sink_id);
        let rec = self.recording.as_mut().unwrap();
        rec.kind = OutputKind::Recording { path: path.clone() };
        let RecordingMode::Shared(state) = &mut rec.mode else {
            unreachable!();
        };
        state.segment = Some(sink);
        state.started_at = Instant::now();
        state.frozen_elapsed = Duration::ZERO;
        Ok(Some(path))
    }

    pub fn start_stream(&mut self, stream_key: &str) -> Result<(), String> {
        if self.stream.is_some() {
            return Err("Already streaming".to_string());
        }
        let created_encoder = self.shared_encoder.is_none();
        if created_encoder {
            output::validate_stream_url(&self.profile)?;
            let spec = output::VideoSpec::for_stream(&self.profile);
            let encoder = SharedVideoEncoder::new(spec)?;
            self.shared_encoder = Some(encoder);
        }
        let sink_id = self.next_sink_id;
        self.next_sink_id += 1;
        let handle = {
            let encoder = self.shared_encoder.as_ref().unwrap();
            match output::spawn_stream_sink(&self.profile, stream_key, encoder, sink_id) {
                Ok(handle) => handle,
                Err(e) => {
                    if created_encoder {
                        self.stop_shared_encoder();
                    }
                    return Err(e);
                }
            }
        };
        let Some(mixed) = handle.audio_txs.first().cloned() else {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                handle.abort(encoder);
            }
            if created_encoder {
                self.stop_shared_encoder();
            }
            return Err("Stream audio pipeline missing".to_string());
        };
        let ladder = output::bitrate_ladder_kbps(
            self.shared_encoder
                .as_ref()
                .map(|encoder| encoder.spec().bitrate_kbps)
                .unwrap_or(self.profile.stream.bitrate_kbps),
        );
        self.audio.add_output_sink(sink_id, mixed, Vec::new());
        self.stream = Some(StreamHandle {
            key: stream_key.trim().to_string(),
            started_at: Instant::now(),
            phase: StreamPhase::Live,
            sink: Some(handle),
            sink_id: Some(sink_id),
            stall_timeout: output::stream_stall_timeout(&self.profile),
            ladder,
            rung: 0,
            audio_bitrate_kbps: self.profile.stream.audio_bitrate_kbps,
            pressure_since: None,
            stable_since: None,
            adjust_retry_at: None,
        });
        Ok(())
    }

    pub fn stop_stream(&mut self) -> Result<(), String> {
        if self.stream.is_none() {
            return Err("Not streaming".to_string());
        }
        if let Some(spec) = self
            .shared_encoder
            .as_ref()
            .map(|encoder| encoder.spec().conversion())
        {
            self.flush_output_converters(&[spec]);
        }
        let Some(handle) = self.stream.take() else {
            return Err("Not streaming".to_string());
        };
        if let Some(id) = handle.sink_id {
            self.audio.remove_output_sink(id);
        }
        let stall_timeout = handle.stall_timeout;
        let mut sink = handle.sink;
        let healthy = sink
            .as_mut()
            .map(|s| s.check_health(Instant::now(), stall_timeout).is_ok())
            .unwrap_or(true);
        if self.recording_uses_shared_output() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                if let Some(sink) = sink {
                    if healthy {
                        sink.stop(encoder);
                    } else {
                        sink.abort(encoder);
                    }
                }
            }
        } else if let Some(mut encoder) = self.shared_encoder.take() {
            encoder.finish();
            if let Some(sink) = sink {
                if healthy {
                    sink.stop(&encoder);
                } else {
                    sink.abort(&encoder);
                }
            }
        }
        self.clear_output_converters_if_idle();
        Ok(())
    }

    fn release_stream_sink(&mut self) {
        let Some(handle) = self.stream.as_mut() else {
            return;
        };
        if let Some(id) = handle.sink_id.take() {
            self.audio.remove_output_sink(id);
        }
        if let Some(sink) = handle.sink.take() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.abort(encoder);
            }
        }
    }

    fn change_stream_bitrate(
        &mut self,
        new_rung: usize,
        reason: &str,
        spawn_sink: bool,
    ) -> Result<(), String> {
        let (old_bitrate, new_bitrate, key) = {
            let handle = self
                .stream
                .as_ref()
                .ok_or_else(|| "Not streaming".to_string())?;
            if new_rung >= handle.ladder.len() {
                return Err(format!("Invalid adaptive bitrate rung {new_rung}"));
            }
            if new_rung == handle.rung {
                return Ok(());
            }
            (
                handle.ladder[handle.rung],
                handle.ladder[new_rung],
                handle.key.clone(),
            )
        };
        let new_spec = {
            let encoder = self
                .shared_encoder
                .as_ref()
                .ok_or_else(|| "Shared encoder unavailable".to_string())?;
            let mut spec = encoder.spec().clone();
            spec.bitrate_kbps = new_bitrate;
            spec
        };
        let new_encoder = SharedVideoEncoder::new(new_spec)?;
        let split_rec = if self.profile.recording.split_on_stream_bitrate_change {
            self.active_shared_recording_params()
        } else {
            None
        };
        let old_encoder = self
            .shared_encoder
            .take()
            .ok_or_else(|| "Shared encoder unavailable".to_string())?;
        if split_rec.is_some() {
            if let Some(path) = self.close_shared_recording_segment(&old_encoder) {
                self.emit(EngineEvent::RecordingSaved(path));
            }
        }
        let old_sink = self.stream.as_mut().and_then(|handle| handle.sink.take());
        let old_sink_id = self
            .stream
            .as_mut()
            .and_then(|handle| handle.sink_id.take());
        if let Some(id) = old_sink_id {
            self.audio.remove_output_sink(id);
        }
        if let Some(sink) = old_sink {
            sink.abort(&old_encoder);
        }
        old_encoder.stop();
        self.shared_encoder = Some(new_encoder);
        if let Some((rec_cfg, track_channels)) = split_rec {
            let result = {
                let encoder = self.shared_encoder.as_ref().unwrap();
                Self::open_shared_recording_segment(
                    &mut self.next_sink_id,
                    &self.audio,
                    &mut self.recording_sink_id,
                    &rec_cfg,
                    &track_channels,
                    encoder,
                )
            };
            match result {
                Ok(sink) => {
                    let path = sink.path.clone();
                    if let Some(rec) = self.recording.as_mut() {
                        if let RecordingMode::Shared(state) = &mut rec.mode {
                            state.segment = Some(sink);
                            state.started_at = Instant::now();
                            state.frozen_elapsed = Duration::ZERO;
                            rec.kind = OutputKind::Recording { path };
                        }
                    }
                }
                Err(e) => {
                    self.emit(EngineEvent::Error(format!(
                        "Recording failed after adaptive bitrate change: {e}"
                    )));
                }
            }
        }
        if let Some(handle) = self.stream.as_mut() {
            handle.rung = new_rung;
            handle.pressure_since = None;
            handle.stable_since = None;
            handle.adjust_retry_at = None;
        }
        eprintln!("camerino: adaptive bitrate: {old_bitrate} -> {new_bitrate} kbps ({reason})");
        if spawn_sink {
            let sink_id = self.next_sink_id;
            self.next_sink_id += 1;
            let encoder = self.shared_encoder.as_ref().unwrap();
            let sink = output::spawn_stream_sink(&self.profile, &key, encoder, sink_id)?;
            let Some(mixed) = sink.audio_txs.first().cloned() else {
                if let Some(encoder) = self.shared_encoder.as_ref() {
                    sink.abort(encoder);
                }
                return Err("Stream audio pipeline missing".to_string());
            };
            self.audio.add_output_sink(sink_id, mixed, Vec::new());
            if let Some(handle) = self.stream.as_mut() {
                handle.sink = Some(sink);
                handle.sink_id = Some(sink_id);
                handle.audio_bitrate_kbps = self.profile.stream.audio_bitrate_kbps;
            }
        }
        Ok(())
    }

    fn apply_live_adaptive_change(&mut self, now: Instant, to_rung: usize, reason: &str) {
        if let Err(e) = self.change_stream_bitrate(to_rung, reason, true) {
            eprintln!("camerino: adaptive bitrate change failed: {e}");
            let sink_missing = self
                .stream
                .as_ref()
                .is_some_and(|handle| handle.sink.is_none());
            if sink_missing {
                self.release_stream_sink();
                if let Some(handle) = self.stream.as_mut() {
                    handle.phase = StreamPhase::Reconnecting {
                        attempt: 0,
                        next_attempt_at: Some(now + reconnect_delay(0)),
                    };
                }
                self.emit(EngineEvent::StreamReconnecting);
            } else if let Some(handle) = self.stream.as_mut() {
                handle.adjust_retry_at = Some(now + ADAPTIVE_RETRY_DELAY);
            }
        }
    }

    fn adaptive_downshift_for_retry(&mut self, reason: &str) {
        if !self.profile.stream.adaptive_bitrate || self.recording_suspends_adaptation() {
            return;
        }
        let Some(handle) = self.stream.as_ref() else {
            return;
        };
        if handle.rung + 1 >= handle.ladder.len() {
            return;
        }
        let to_rung = handle.rung + 1;
        if let Err(e) = self.change_stream_bitrate(to_rung, &format!("reconnect: {reason}"), false)
        {
            eprintln!("camerino: adaptive bitrate downshift failed: {e}");
        }
    }

    fn stream_reconnect_failed(&mut self, now: Instant, reason: &str) {
        let mut delay = reconnect_delay(0);
        if let Some(handle) = self.stream.as_mut() {
            if let StreamPhase::Reconnecting {
                attempt,
                next_attempt_at,
            } = &mut handle.phase
            {
                *attempt = attempt.saturating_add(1);
                delay = reconnect_delay(*attempt);
                *next_attempt_at = Some(now + delay);
            }
        }
        self.adaptive_downshift_for_retry(reason);
        eprintln!(
            "camerino: stream reconnect attempt failed: {reason}; retrying in {}s",
            delay.as_secs()
        );
    }

    fn attempt_stream_reconnect(&mut self, now: Instant) {
        let Some(key) = self.stream.as_ref().map(|h| h.key.clone()) else {
            return;
        };
        let sink_id = self.next_sink_id;
        let spawned = match self.shared_encoder.as_ref() {
            Some(encoder) => output::spawn_stream_sink(&self.profile, &key, encoder, sink_id),
            None => Err("shared encoder unavailable".to_string()),
        };
        let sink = match spawned {
            Ok(sink) => sink,
            Err(e) => {
                self.stream_reconnect_failed(now, &e);
                return;
            }
        };
        let Some(mixed) = sink.audio_txs.first().cloned() else {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.abort(encoder);
            }
            self.stream_reconnect_failed(now, "stream audio pipeline missing");
            return;
        };
        self.next_sink_id += 1;
        self.audio.add_output_sink(sink_id, mixed, Vec::new());
        if let Some(handle) = self.stream.as_mut() {
            handle.sink = Some(sink);
            handle.sink_id = Some(sink_id);
            handle.audio_bitrate_kbps = self.profile.stream.audio_bitrate_kbps;
            if let StreamPhase::Reconnecting {
                next_attempt_at, ..
            } = &mut handle.phase
            {
                *next_attempt_at = None;
            }
        }
    }

    fn poll_stream(&mut self, now: Instant) {
        enum StreamStep {
            None,
            Attempt,
            Reconnected,
            Adapt {
                to_rung: usize,
                reason: &'static str,
            },
            Lost {
                reason: String,
                was_live: bool,
            },
        }
        let adaptive_enabled = self.profile.stream.adaptive_bitrate;
        let adaptive_suspended = self.recording_suspends_adaptation();
        let step = {
            let Some(handle) = self.stream.as_mut() else {
                return;
            };
            match &mut handle.phase {
                StreamPhase::Live => match handle.sink.as_mut() {
                    Some(sink) => {
                        let timeout = handle.stall_timeout;
                        let health = sink.check_health(now, timeout);
                        let dropped = sink.take_dropped_chunks();
                        let pressure = sink.under_pressure(now);
                        let started = sink.has_started();
                        match health {
                            Err(reason) => StreamStep::Lost {
                                reason,
                                was_live: true,
                            },
                            Ok(()) => match handle.update_adaptive(
                                now,
                                adaptive_enabled,
                                adaptive_suspended,
                                started,
                                dropped,
                                pressure,
                            ) {
                                AdaptiveDecision::None => StreamStep::None,
                                AdaptiveDecision::Down { immediate } => {
                                    let to_rung = handle.rung + 1;
                                    if to_rung < handle.ladder.len() {
                                        StreamStep::Adapt {
                                            to_rung,
                                            reason: if immediate {
                                                "sink queue full"
                                            } else {
                                                "upload backpressure"
                                            },
                                        }
                                    } else {
                                        StreamStep::None
                                    }
                                }
                                AdaptiveDecision::Up => {
                                    if handle.rung > 0 {
                                        StreamStep::Adapt {
                                            to_rung: handle.rung - 1,
                                            reason: "upload stable",
                                        }
                                    } else {
                                        StreamStep::None
                                    }
                                }
                            },
                        }
                    }
                    None => StreamStep::Lost {
                        reason: "stream sink missing".to_string(),
                        was_live: true,
                    },
                },
                StreamPhase::Reconnecting {
                    next_attempt_at, ..
                } => {
                    if let Some(sink) = handle.sink.as_mut() {
                        match sink.check_health(now, handle.stall_timeout) {
                            Err(reason) => StreamStep::Lost {
                                reason,
                                was_live: false,
                            },
                            Ok(()) if sink.has_started() => StreamStep::Reconnected,
                            Ok(()) => StreamStep::None,
                        }
                    } else if next_attempt_at.is_some_and(|t| now >= t) {
                        StreamStep::Attempt
                    } else {
                        StreamStep::None
                    }
                }
            }
        };
        match step {
            StreamStep::None => {}
            StreamStep::Attempt => self.attempt_stream_reconnect(now),
            StreamStep::Adapt { to_rung, reason } => {
                self.apply_live_adaptive_change(now, to_rung, reason);
            }
            StreamStep::Reconnected => {
                if let Some(handle) = self.stream.as_mut() {
                    handle.phase = StreamPhase::Live;
                }
                self.emit(EngineEvent::StreamReconnected);
            }
            StreamStep::Lost { reason, was_live } => {
                eprintln!("camerino: stream connection lost: {reason}");
                self.release_stream_sink();
                let mut failed_retry_in = None;
                if let Some(handle) = self.stream.as_mut() {
                    if was_live {
                        handle.phase = StreamPhase::Reconnecting {
                            attempt: 0,
                            next_attempt_at: Some(now + reconnect_delay(0)),
                        };
                    } else if let StreamPhase::Reconnecting {
                        attempt,
                        next_attempt_at,
                    } = &mut handle.phase
                    {
                        *attempt = attempt.saturating_add(1);
                        let delay = reconnect_delay(*attempt);
                        *next_attempt_at = Some(now + delay);
                        failed_retry_in = Some(delay);
                    }
                }
                self.adaptive_downshift_for_retry(&reason);
                if let Some(delay) = failed_retry_in {
                    eprintln!(
                        "camerino: stream reconnect attempt failed: {reason}; retrying in {}s",
                        delay.as_secs()
                    );
                }
                if was_live {
                    self.emit(EngineEvent::StreamReconnecting);
                }
            }
        }
    }

    pub fn read_preview(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.gl.make_current();
        let w = self.preview_target.width;
        let h = self.preview_target.height;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        if self.gl.read_target(&self.preview_target, &mut buf) {
            Some((buf, w, h))
        } else {
            None
        }
    }

    pub fn export_preview_dmabuf(&mut self) -> Result<ExportedPreview, PreviewExportError> {
        self.gl.make_current();
        self.preview_ring.export(&self.preview_target)
    }

    pub fn export_program_preview_dmabuf(&mut self) -> Result<ExportedPreview, PreviewExportError> {
        self.gl.make_current();
        self.program_preview_ring
            .export(&self.program_preview_target)
    }

    pub fn read_program_preview(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.gl.make_current();
        let w = self.program_preview_target.width;
        let h = self.program_preview_target.height;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        if self.gl.read_target(&self.program_preview_target, &mut buf) {
            Some((buf, w, h))
        } else {
            None
        }
    }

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
        self.sources
            .get(source_id)
            .map(|s| s.capture_status.clone())
    }

    pub fn media_is_playing(&self, source_id: &str) -> Option<bool> {
        self.sources
            .get(source_id)
            .and_then(|rt| rt.media.as_ref().map(|m| m.is_playing()))
    }

    pub fn media_pause(&mut self, source_id: &str) {
        if let Some(m) = self
            .sources
            .get_mut(source_id)
            .and_then(|rt| rt.media.as_mut())
        {
            m.pause();
        }
    }

    pub fn media_resume(&mut self, source_id: &str) {
        if let Some(m) = self
            .sources
            .get_mut(source_id)
            .and_then(|rt| rt.media.as_mut())
        {
            m.resume();
        }
    }

    pub fn media_restart(&mut self, source_id: &str) {
        if let Some(m) = self
            .sources
            .get_mut(source_id)
            .and_then(|rt| rt.media.as_mut())
        {
            m.restart();
        }
    }

    pub fn browser_reload(&mut self, source_id: &str) {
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
        self.poll_recording_error();
        self.poll_portal();
        self.poll_stream(now);
        self.audio.poll_devices();
        let outputs_active = self.has_active_outputs();

        if outputs_active {
            self.gl.make_current();
            if self.upload_pending_frames() {
                self.preview_dirty = true;
            }
            self.update_stinger_texture();
        }

        // Check transition completion.
        let mut transition_done = false;
        if let Some(t) = &self.transition {
            let elapsed = now.saturating_duration_since(t.started).as_millis() as u64;
            if elapsed >= t.duration_ms() {
                transition_done = true;
            }
        }
        if transition_done {
            self.finish_transition();
        }
        self.update_audio_scene_mix(now);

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
        if let Some(rec) = self.recording.as_mut() {
            if let RecordingMode::Own(handle) = &mut rec.mode {
                if !handle.is_paused() {
                    own_spec = Some(handle.conversion);
                }
            }
        }
        if shared_consumer {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                shared_spec = Some(encoder.spec().conversion());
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

    fn transition_render_info(&self, now: Instant) -> Option<(u8, SlideDir, f32, f64, u64, u64)> {
        let t = self.transition.as_ref()?;
        let elapsed_ms = now.saturating_duration_since(t.started).as_millis() as f64;
        let (kind, duration_ms, dir, point_ms) = match &t.kind {
            ActiveTransitionKind::Fade { duration_ms } => {
                (0u8, *duration_ms as u64, SlideDir::Left, 0u64)
            }
            ActiveTransitionKind::Slide { dir, duration_ms } => {
                (1u8, *duration_ms as u64, *dir, 0u64)
            }
            ActiveTransitionKind::Stinger {
                point_ms,
                duration_ms,
                ..
            } => (2u8, *duration_ms, SlideDir::Left, *point_ms),
        };
        let duration = duration_ms.max(1) as f64;
        let progress = (elapsed_ms / duration).clamp(0.0, 1.0) as f32;
        Some((kind, dir, progress, elapsed_ms, point_ms, duration_ms))
    }

    fn transition_scene_ids(&self) -> (String, String) {
        match &self.transition {
            Some(tr) => (tr.from_scene.clone(), tr.to_scene.clone()),
            None => (String::new(), String::new()),
        }
    }

    fn render_transition_scene_pair(&self, profile: &Profile, from_id: &str, to_id: &str) {
        if let Some(scene) = profile.scene(from_id) {
            self.render_scene(scene, &self.scene_a, 1.0);
        } else {
            self.gl.bind_target(Some(&self.scene_a));
            self.gl.clear(0.0, 0.0, 0.0, 1.0);
        }
        if let Some(scene) = profile.scene(to_id) {
            self.render_scene(scene, &self.scene_b, 1.0);
        } else {
            self.gl.bind_target(Some(&self.scene_b));
            self.gl.clear(0.0, 0.0, 0.0, 1.0);
        }
    }

    /// Renders the preview canvas (and optionally the Program preview pane) on demand.
    /// Returns true when the preview images changed and should be uploaded to the UI.
    pub fn render_previews(&mut self, include_program: bool) -> bool {
        let mut browser_changed = false;
        let mut browser_updates: Vec<(String, u64)> = Vec::new();
        for (id, rt) in &self.sources {
            if let Some(b) = rt.browser.as_ref() {
                if let Ok(gpu) = b.shared.try_borrow() {
                    let seen = self.browser_seen.get(id).copied();
                    if seen != Some(gpu.seq) {
                        browser_changed = true;
                    }
                    browser_updates.push((id.clone(), gpu.seq));
                }
            }
        }
        let transition_active = self.transition.is_some();
        let pending = self.has_pending_frames();
        if !self.preview_dirty && !pending && !browser_changed && !transition_active {
            return false;
        }
        self.gl.make_current();
        self.upload_pending_frames();
        self.update_stinger_texture();
        let profile = self.profile.clone();
        let cw = profile.canvas.width.max(2);
        let ch = profile.canvas.height.max(2);
        let preview_w = self.preview_target.width;
        let preview_scale = preview_w as f32 / cw as f32;
        let now = Instant::now();
        let transition_info = self.transition_render_info(now);
        if transition_info.is_some() {
            self.update_audio_scene_mix(now);
        }

        if !profile.studio_mode {
            if let Some((kind, dir, t, elapsed_ms, point_ms, _duration)) = transition_info {
                let (from_id, to_id) = self.transition_scene_ids();
                self.render_transition_scene_pair(&profile, &from_id, &to_id);
                self.composite_transition_preview(
                    &self.preview_target,
                    kind,
                    dir,
                    t,
                    elapsed_ms,
                    point_ms,
                    cw,
                    ch,
                    preview_scale,
                );
            } else if self.has_active_outputs() && self.program_target_fresh {
                // Program already rendered this exact scene for an active
                // Output; copy it at preview resolution instead of compositing
                // the scene a second time.
                self.gl.bind_target(Some(&self.preview_target));
                self.gl.draw_target_ex(
                    &self.preview_target,
                    &self.program_target,
                    0.0,
                    0.0,
                    self.preview_target.width as f32,
                    self.preview_target.height as f32,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_COPY | FLAG_FLIP | FLAG_OPAQUE,
                    1.0,
                );
            } else {
                let preview_scene_id = self.program_scene_id.clone();
                if let Some(scene) = profile.scene(&preview_scene_id).cloned() {
                    self.render_scene(&scene, &self.preview_target, preview_scale);
                } else {
                    self.gl.bind_target(Some(&self.preview_target));
                    self.gl.clear(0.0, 0.0, 0.0, 1.0);
                }
            }
        } else {
            let preview_scene_id = self.preview_scene_id.clone();
            if let Some(scene) = profile.scene(&preview_scene_id).cloned() {
                self.render_scene(&scene, &self.preview_target, preview_scale);
            } else {
                self.gl.bind_target(Some(&self.preview_target));
                self.gl.clear(0.0, 0.0, 0.0, 1.0);
            }
        }

        if !include_program {
            self.preview_dirty = false;
            for (id, seq) in browser_updates {
                self.browser_seen.insert(id, seq);
            }
            return true;
        }
        if let Some((kind, dir, t, elapsed_ms, point_ms, _duration)) = transition_info {
            let (from_id, to_id) = self.transition_scene_ids();
            self.render_transition_scene_pair(&profile, &from_id, &to_id);
            self.composite_transition_preview(
                &self.program_preview_target,
                kind,
                dir,
                t,
                elapsed_ms,
                point_ms,
                cw,
                ch,
                preview_scale,
            );
        } else {
            let program_scene_id = self.program_scene_id.clone();
            if let Some(scene) = profile.scene(&program_scene_id).cloned() {
                self.render_scene(&scene, &self.program_preview_target, preview_scale);
            } else {
                self.gl.bind_target(Some(&self.program_preview_target));
                self.gl.clear(0.0, 0.0, 0.0, 1.0);
            }
        }
        self.preview_dirty = false;
        for (id, seq) in browser_updates {
            self.browser_seen.insert(id, seq);
        }
        true
    }

    fn upload_pending_frames(&mut self) -> bool {
        let mut uploaded_any = false;
        // Upload media / capture frames.
        let source_ids: Vec<String> = self.sources.keys().cloned().collect();
        for id in &source_ids {
            let gl = self.gl.clone();
            let Some(rt) = self.sources.get_mut(id) else {
                continue;
            };
            let media_frame = rt.media.as_ref().and_then(|m| {
                let uploaded = m.uploaded_generation;
                m.latest_frame().filter(|f| f.generation != uploaded)
            });
            if let Some(frame) = media_frame {
                let tex_flags = if frame.bgra {
                    FLAG_SWIZZLE | FLAG_OPAQUE
                } else {
                    0
                };
                match &mut rt.texture {
                    SourceTexture::Texture {
                        texture,
                        width,
                        height,
                        flags,
                    } => {
                        if *texture != 0 && *width == frame.width && *height == frame.height {
                            gl.texture_update(*texture, frame.width, frame.height, &frame.data);
                            *flags = tex_flags;
                        } else {
                            if *texture != 0 {
                                gl.texture_destroy(*texture);
                            }
                            *texture = gl.texture_create(frame.width, frame.height, &frame.data);
                            *width = frame.width;
                            *height = frame.height;
                            *flags = tex_flags;
                        }
                    }
                    other => {
                        if let SourceTexture::Texture { texture, .. } = other {
                            if *texture != 0 {
                                gl.texture_destroy(*texture);
                            }
                        }
                        let tex = gl.texture_create(frame.width, frame.height, &frame.data);
                        *other = SourceTexture::Texture {
                            texture: tex,
                            width: frame.width,
                            height: frame.height,
                            flags: tex_flags,
                        };
                    }
                }
                uploaded_any = true;
                if let Some(media) = rt.media.as_mut() {
                    media.uploaded_generation = frame.generation;
                }
            }

            let cap_info = rt.capture.as_ref().and_then(|cap| {
                let uploaded = cap.uploaded_generation;
                let l = cap.latest.lock().unwrap();
                let has_frame = !l.data.is_empty() || l.dma.is_some();
                if l.generation != uploaded && l.width > 0 && l.height > 0 && has_frame {
                    Some((l.width, l.height, l.format_code, l.generation))
                } else {
                    None
                }
            });
            if let Some((w, h, fmt, gen)) = cap_info {
                let flags = FLAG_OPAQUE | if fmt == 0 { FLAG_SWIZZLE } else { 0 };
                let mut import_error: Option<String> = None;
                if let Some(cap) = rt.capture.as_ref() {
                    let l = cap.latest.lock().unwrap();
                    match &mut rt.texture {
                        SourceTexture::Texture {
                            texture,
                            width,
                            height,
                            flags: f,
                        } if *texture != 0 && *width == w && *height == h => {
                            if let Some(dma) = l.dma.as_ref() {
                                if !gl.texture_update_dmabuf(
                                    *texture,
                                    w,
                                    h,
                                    dma.fourcc,
                                    dma.modifier,
                                    dma.fd,
                                    dma.offset,
                                    dma.stride,
                                ) {
                                    import_error = Some(camerino_render::gl::last_gl_error());
                                }
                            } else {
                                gl.texture_update(*texture, w, h, &l.data);
                            }
                            *f = flags;
                        }
                        other => {
                            if let SourceTexture::Texture { texture, .. } = other {
                                if *texture != 0 {
                                    gl.texture_destroy(*texture);
                                }
                            }
                            let tex = if let Some(dma) = l.dma.as_ref() {
                                let tex = gl.texture_create(w, h, &[]);
                                if !gl.texture_update_dmabuf(
                                    tex,
                                    w,
                                    h,
                                    dma.fourcc,
                                    dma.modifier,
                                    dma.fd,
                                    dma.offset,
                                    dma.stride,
                                ) {
                                    import_error = Some(camerino_render::gl::last_gl_error());
                                }
                                tex
                            } else {
                                gl.texture_create(w, h, &l.data)
                            };
                            *other = SourceTexture::Texture {
                                texture: tex,
                                width: w,
                                height: h,
                                flags,
                            };
                        }
                    }
                }
                uploaded_any = true;
                if let Some(cap_mut) = rt.capture.as_mut() {
                    cap_mut.uploaded_generation = gen;
                    if let Some(err) = import_error {
                        if !cap_mut.import_error_logged {
                            cap_mut.import_error_logged = true;
                            eprintln!("camerino: dmabuf texture import failed: {err}");
                        }
                    }
                }
            }
        }
        uploaded_any
    }

    fn has_pending_frames(&self) -> bool {
        for rt in self.sources.values() {
            if let Some(media) = rt.media.as_ref() {
                if media.latest_generation() != media.uploaded_generation {
                    return true;
                }
            }
            if let Some(cap) = rt.capture.as_ref() {
                let uploaded = cap.uploaded_generation;
                let l = cap.latest.lock().unwrap();
                if l.generation != uploaded
                    && l.width > 0
                    && l.height > 0
                    && (!l.data.is_empty() || l.dma.is_some())
                {
                    return true;
                }
            }
        }
        false
    }

    fn update_stinger_texture(&mut self) {
        // Update stinger texture.
        let gl_stinger = self.gl.clone();
        if let Some(t) = self.transition.as_mut() {
            if let ActiveTransitionKind::Stinger { runtime, .. } = &mut t.kind {
                if let Some(frame) = runtime.latest_frame() {
                    if frame.generation != runtime.uploaded_generation {
                        if self.stinger_texture == 0
                            || self.stinger_tex_w != frame.width
                            || self.stinger_tex_h != frame.height
                        {
                            if self.stinger_texture != 0 {
                                gl_stinger.texture_destroy(self.stinger_texture);
                            }
                            self.stinger_texture =
                                gl_stinger.texture_create(frame.width, frame.height, &frame.data);
                            self.stinger_tex_w = frame.width;
                            self.stinger_tex_h = frame.height;
                        } else {
                            gl_stinger.texture_update(
                                self.stinger_texture,
                                frame.width,
                                frame.height,
                                &frame.data,
                            );
                        }
                        self.stinger_uploaded_generation = frame.generation;
                        runtime.uploaded_generation = frame.generation;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn composite_transition(
        &self,
        kind: u8,
        dir: SlideDir,
        t: f32,
        elapsed_ms: f64,
        point_ms: u64,
        cw: u32,
        ch: u32,
        scale: f32,
    ) {
        self.gl.bind_target(Some(&self.program_target));
        self.gl.clear(0.0, 0.0, 0.0, 1.0);
        let w = cw as f32;
        let h = ch as f32;
        let stinger_tex = self.stinger_texture;
        let stinger_w = self.stinger_tex_w as f32;
        let stinger_h = self.stinger_tex_h as f32;
        let target = &self.program_target;
        let a = &self.scene_a;
        let b = &self.scene_b;
        let gl = &self.gl;
        match kind {
            0 => {
                gl.draw_target_ex(
                    target,
                    a,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                gl.draw_target_ex(
                    target,
                    b,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    t,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
            }
            1 => {
                let (ax, ay, bx, by) = match dir {
                    SlideDir::Left => (-w * t, 0.0, w * (1.0 - t), 0.0),
                    SlideDir::Right => (w * t, 0.0, -w * (1.0 - t), 0.0),
                    SlideDir::Up => (0.0, -h * t, 0.0, h * (1.0 - t)),
                    SlideDir::Down => (0.0, h * t, 0.0, -h * (1.0 - t)),
                };
                gl.draw_target_ex(
                    target,
                    a,
                    ax,
                    ay,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                gl.draw_target_ex(
                    target,
                    b,
                    bx,
                    by,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
            }
            _ => {
                let show_b = elapsed_ms >= point_ms as f64;
                let scene = if show_b { b } else { a };
                gl.draw_target_ex(
                    target,
                    scene,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                if stinger_tex != 0 {
                    gl.draw_texture(
                        target,
                        stinger_tex,
                        stinger_w,
                        stinger_h,
                        0.0,
                        0.0,
                        w,
                        h,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        1.0,
                        0,
                        scale,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn composite_transition_preview(
        &self,
        target: &GlTarget,
        kind: u8,
        dir: SlideDir,
        t: f32,
        elapsed_ms: f64,
        point_ms: u64,
        cw: u32,
        ch: u32,
        scale: f32,
    ) {
        self.gl.bind_target(Some(target));
        self.gl.clear(0.0, 0.0, 0.0, 1.0);
        let w = cw as f32;
        let h = ch as f32;
        let stinger_tex = self.stinger_texture;
        let stinger_w = self.stinger_tex_w as f32;
        let stinger_h = self.stinger_tex_h as f32;
        let a = &self.scene_a;
        let b = &self.scene_b;
        let gl = &self.gl;
        match kind {
            0 => {
                gl.draw_target_ex(
                    target,
                    a,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                gl.draw_target_ex(
                    target,
                    b,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    t,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
            }
            1 => {
                let (ax, ay, bx, by) = match dir {
                    SlideDir::Left => (-w * t, 0.0, w * (1.0 - t), 0.0),
                    SlideDir::Right => (w * t, 0.0, -w * (1.0 - t), 0.0),
                    SlideDir::Up => (0.0, -h * t, 0.0, h * (1.0 - t)),
                    SlideDir::Down => (0.0, h * t, 0.0, -h * (1.0 - t)),
                };
                gl.draw_target_ex(
                    target,
                    a,
                    ax,
                    ay,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                gl.draw_target_ex(
                    target,
                    b,
                    bx,
                    by,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
            }
            _ => {
                let show_b = elapsed_ms >= point_ms as f64;
                let scene = if show_b { b } else { a };
                gl.draw_target_ex(
                    target,
                    scene,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                if stinger_tex != 0 {
                    gl.draw_texture(
                        target,
                        stinger_tex,
                        stinger_w,
                        stinger_h,
                        0.0,
                        0.0,
                        w,
                        h,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        1.0,
                        0,
                        scale,
                    );
                }
            }
        }
    }

    fn render_scene(&self, scene: &SceneConfig, target: &GlTarget, scale: f32) {
        self.gl.bind_target(Some(target));
        self.gl.clear(0.0, 0.0, 0.0, 1.0);
        for placement in &scene.placements {
            if !placement.visible || placement.opacity <= 0.0 {
                continue;
            }
            if self
                .profile
                .source(&placement.source_id)
                .is_some_and(|source| source.kind.is_audio())
            {
                continue;
            }
            let opacity = placement.opacity.clamp(0.0, 1.0);
            let kind = self
                .profile
                .source(&placement.source_id)
                .map(|source| &source.kind);
            let solid = matches!(kind, Some(SourceKind::SolidColor { .. }));
            let content_visible = self
                .sources
                .get(&placement.source_id)
                .and_then(|rt| placement_visible_content_rect(rt, placement, kind));
            let silhouette = bounds::shadow_silhouette(placement, content_visible, kind);
            let shadow_radius =
                silhouette.map(|rect| bounds::clamped_corner_radius(placement.corner_radius, rect));
            if let (Some(silhouette), Some(radius)) = (silhouette, shadow_radius) {
                for shadow in &placement.shadows {
                    if shadow.kind == ShadowKind::Outer {
                        draw_placement_shadow(
                            &self.gl, target, silhouette, radius, shadow, opacity, scale,
                        );
                    }
                }
            }
            let frame = bounds::decoration_frame(placement);
            if placement.fill_enabled && !solid {
                if let Some(frame) = frame {
                    let [r, g, b, a] = color_to_rgb(&placement.fill_color);
                    let radius = bounds::clamped_corner_radius(placement.corner_radius, frame);
                    self.gl.draw_rect(
                        target,
                        frame.x,
                        frame.y,
                        frame.w,
                        frame.h,
                        radius,
                        r as f32 / 255.0,
                        g as f32 / 255.0,
                        b as f32 / 255.0,
                        (a as f32 / 255.0) * opacity,
                        scale,
                    );
                }
            }
            if let Some(rt) = self.sources.get(&placement.source_id) {
                match &rt.texture {
                    SourceTexture::None => {}
                    SourceTexture::Texture {
                        texture,
                        width,
                        height,
                        flags,
                    } => {
                        if *texture != 0 {
                            let runtime_dims = Some((*width as f32, *height as f32));
                            let intrinsic = kind
                                .and_then(|k| bounds::intrinsic_size(k, placement, runtime_dims));
                            if let Some(geometry) = bounds::placement_geometry(placement, intrinsic)
                            {
                                let visible = geometry.visible;
                                let radius =
                                    bounds::clamped_corner_radius(placement.corner_radius, visible);
                                if solid && placement.bounds_mode.is_active() {
                                    // Solid Color is a uniform 1x1 texture; bounds geometry uses
                                    // the stored Auto size as its reference aspect, while the draw
                                    // samples the full 1x1 texture into the computed rectangle.
                                    self.gl.draw_texture_filtered(
                                        target,
                                        *texture,
                                        1.0,
                                        1.0,
                                        visible.x,
                                        visible.y,
                                        visible.w,
                                        visible.h,
                                        radius,
                                        0.0,
                                        0.0,
                                        0.0,
                                        0.0,
                                        opacity,
                                        *flags,
                                        scale,
                                        placement.scale_filter,
                                    );
                                } else {
                                    self.gl.draw_texture_filtered(
                                        target,
                                        *texture,
                                        *width as f32,
                                        *height as f32,
                                        visible.x,
                                        visible.y,
                                        visible.w,
                                        visible.h,
                                        radius,
                                        geometry.crop_left,
                                        geometry.crop_top,
                                        geometry.crop_right,
                                        geometry.crop_bottom,
                                        opacity,
                                        *flags,
                                        scale,
                                        placement.scale_filter,
                                    );
                                }
                            }
                        }
                    }
                    SourceTexture::Browser => {
                        if let Some(browser) = rt.browser.as_ref() {
                            if let Ok(gpu) = browser.shared.try_borrow() {
                                let runtime_dims =
                                    Some((gpu.target.width as f32, gpu.target.height as f32));
                                let intrinsic = kind.and_then(|k| {
                                    bounds::intrinsic_size(k, placement, runtime_dims)
                                });
                                if let Some(geometry) =
                                    bounds::placement_geometry(placement, intrinsic)
                                {
                                    let visible = geometry.visible;
                                    let radius = bounds::clamped_corner_radius(
                                        placement.corner_radius,
                                        visible,
                                    );
                                    self.gl.draw_target_ex_filtered(
                                        target,
                                        &gpu.target,
                                        visible.x,
                                        visible.y,
                                        visible.w,
                                        visible.h,
                                        radius,
                                        geometry.crop_left,
                                        geometry.crop_top,
                                        geometry.crop_right,
                                        geometry.crop_bottom,
                                        opacity,
                                        FLAG_FLIP | FLAG_PREMULT,
                                        scale,
                                        placement.scale_filter,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            if let (Some(silhouette), Some(radius)) = (silhouette, shadow_radius) {
                for shadow in &placement.shadows {
                    if shadow.kind == ShadowKind::Inner {
                        draw_placement_shadow(
                            &self.gl, target, silhouette, radius, shadow, opacity, scale,
                        );
                    }
                }
            }
            if placement.stroke_enabled {
                if let (Some(frame), Some((inner, outer))) = (
                    frame,
                    bounds::stroke_distances(placement.stroke_width, placement.stroke_align),
                ) {
                    let [r, g, b, a] = color_to_rgb(&placement.stroke_color);
                    let radius = bounds::clamped_corner_radius(placement.corner_radius, frame);
                    self.gl.draw_rect_stroke(
                        target,
                        frame.x,
                        frame.y,
                        frame.w,
                        frame.h,
                        radius,
                        inner,
                        outer,
                        r as f32 / 255.0,
                        g as f32 / 255.0,
                        b as f32 / 255.0,
                        (a as f32 / 255.0) * opacity,
                        scale,
                    );
                }
            }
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

fn draw_placement_shadow(
    gl: &GlEngine,
    target: &GlTarget,
    rect: bounds::Rect,
    radius: f32,
    shadow: &ShadowConfig,
    opacity: f32,
    scale: f32,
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
    );
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(handle) = self.recording.take() {
            if let Some(id) = self.recording_sink_id.take() {
                self.audio.remove_output_sink(id);
            }
            match handle.mode {
                RecordingMode::Own(own) => own.stop(),
                RecordingMode::Shared(mut state) => {
                    if let Some(segment) = state.segment.take() {
                        if let Some(encoder) = self.shared_encoder.as_ref() {
                            segment.stop(encoder);
                        }
                    }
                }
            }
        }
        if self.stream.is_some() {
            let _ = self.stop_stream();
        }
        if let Some(encoder) = self.shared_encoder.take() {
            encoder.stop();
        }
        self.cancel_transition();
        let ids: Vec<String> = self.sources.keys().cloned().collect();
        for id in ids {
            if let Some(rt) = self.sources.remove(&id) {
                self.drop_runtime(rt);
            }
        }
        if self.stinger_texture != 0 {
            self.gl.texture_destroy(self.stinger_texture);
            self.stinger_texture = 0;
        }
        self.audio.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        BoundsMode, ColorRange, ColorSpace, ScaleFilter, ShadowConfig, ShadowKind, SourcePlacement,
        StrokeAlign, TransitionsConfig,
    };

    // GPU tests create independent EGL contexts and DMA-BUF exports; running them
    // concurrently on the same render node makes driver operations flaky.
    static GL_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn gl_test_lock() -> std::sync::MutexGuard<'static, ()> {
        GL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn preview_dims_fits_box_and_caps_to_canvas() {
        let default = PreviewConfig::default();
        assert_eq!(preview_dims(1920, 1080, &default), (480, 270));
        assert_eq!(preview_dims(1280, 720, &default), (480, 270));
        assert_eq!(preview_dims(1440, 1080, &default), (400, 300));
        assert_eq!(preview_dims(640, 360, &default), (480, 270));
        assert_eq!(preview_dims(160, 90, &default), (160, 90));

        let high = PreviewConfig {
            enabled: true,
            max_width: 1920,
            max_height: 1080,
            fps: 30,
        };
        assert_eq!(preview_dims(1920, 1080, &high), (1920, 1080));
        assert_eq!(preview_dims(3840, 2160, &high), (1920, 1080));
        assert_eq!(preview_dims(1080, 1920, &high), (608, 1080));

        let clamped = PreviewConfig {
            enabled: true,
            max_width: 0,
            max_height: 99999,
            fps: 0,
        };
        assert_eq!(preview_dims(1920, 1080, &clamped), (160, 90));
    }

    #[test]
    fn tick_without_outputs_invalidates_program_target_reuse() {
        let _gl_guard = gl_test_lock();
        let Some(mut engine) = transition_test_engine(false) else {
            return;
        };
        engine.program_target_fresh = true;
        engine.tick(Instant::now());
        assert!(!engine.program_target_fresh);
    }

    #[test]
    fn dmabuf_export_roundtrip_preserves_orientation() {
        let _gl_guard = gl_test_lock();
        let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
            "/dev/dri/renderD129"
        } else {
            "/dev/dri/renderD128"
        };
        let Ok(gl) = GlEngine::new(render_node) else {
            return;
        };
        if !gl.has_dmabuf_export() {
            return;
        }
        gl.make_current();
        let src = gl.target_new(4, 4);
        let export_target = gl.target_new(4, 4);
        let dst = gl.target_new(4, 4);
        let red = [255u8, 0, 0, 255];
        let blue = [0u8, 0, 255, 255];
        let red_tex = gl.texture_create(1, 1, &red);
        let blue_tex = gl.texture_create(1, 1, &blue);
        gl.bind_target(Some(&src));
        gl.clear(0.0, 0.0, 0.0, 1.0);
        gl.draw_texture(
            &src,
            red_tex,
            1.0,
            1.0,
            0.0,
            0.0,
            4.0,
            2.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
        );
        gl.draw_texture(
            &src,
            blue_tex,
            1.0,
            1.0,
            0.0,
            2.0,
            4.0,
            2.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
        );
        gl.bind_target(Some(&export_target));
        gl.draw_target_ex(
            &export_target,
            &src,
            0.0,
            0.0,
            4.0,
            4.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_COPY | FLAG_OPAQUE,
            1.0,
        );
        let Some(export) = gl.export_target_dmabuf(&export_target) else {
            panic!(
                "dmabuf export failed: {}",
                camerino_render::gl::last_gl_error()
            );
        };
        let imported = gl.texture_create(4, 4, &[0u8; 64]);
        assert!(gl.texture_update_dmabuf(
            imported,
            4,
            4,
            export.fourcc,
            export.modifier,
            export.fd,
            export.offset,
            export.stride,
        ));
        unsafe {
            libc::close(export.fd);
        }
        gl.bind_target(Some(&dst));
        gl.clear(0.0, 0.0, 0.0, 1.0);
        gl.draw_texture(
            &dst,
            imported,
            4.0,
            4.0,
            0.0,
            0.0,
            4.0,
            4.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
        );
        let mut buf = vec![0u8; 4 * 4 * 4];
        assert!(gl.read_target(&dst, &mut buf));
        let top = &buf[0..4];
        let bottom = &buf[3 * 4 * 4..3 * 4 * 4 + 4];
        assert!(top[0] > 200 && top[2] < 50, "top row was {top:?}");
        assert!(
            bottom[2] > 200 && bottom[0] < 50,
            "bottom row was {bottom:?}"
        );
        gl.texture_destroy(red_tex);
        gl.texture_destroy(blue_tex);
        gl.texture_destroy(imported);
    }

    #[test]
    fn placement_scale_filters_sample_and_clamp_to_crop() {
        let _gl_guard = gl_test_lock();
        let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
            "/dev/dri/renderD129"
        } else {
            "/dev/dri/renderD128"
        };
        let Ok(gl) = GlEngine::new(render_node) else {
            return;
        };
        gl.make_current();
        let red_blue = [
            255u8, 0, 0, 255, //
            0, 0, 255, 255,
        ];
        let tex = gl.texture_create(2, 1, &red_blue);
        let dst = gl.target_new(4, 1);
        let render = |scale_filter: ScaleFilter| {
            gl.bind_target(Some(&dst));
            gl.clear(0.0, 0.0, 0.0, 1.0);
            gl.draw_texture_filtered(
                &dst,
                tex,
                2.0,
                1.0,
                0.0,
                0.0,
                4.0,
                1.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                FLAG_OPAQUE,
                1.0,
                scale_filter,
            );
            let mut buf = vec![0u8; 4 * 4];
            assert!(gl.read_target(&dst, &mut buf));
            buf
        };
        let nearest = render(ScaleFilter::Nearest);
        assert!(
            nearest[0] > 200 && nearest[2] < 50,
            "nearest left {nearest:?}"
        );
        assert!(
            nearest[8] < 50 && nearest[10] > 200,
            "nearest right {nearest:?}"
        );
        let bilinear = render(ScaleFilter::Bilinear);
        assert!(
            bilinear[4] > 20 && bilinear[6] > 20,
            "bilinear left blend {bilinear:?}"
        );
        assert!(
            bilinear[8] > 20 && bilinear[10] > 20,
            "bilinear right blend {bilinear:?}"
        );
        let area_dst = gl.target_new(1, 1);
        gl.bind_target(Some(&area_dst));
        gl.clear(0.0, 0.0, 0.0, 1.0);
        gl.draw_texture_filtered(
            &area_dst,
            tex,
            2.0,
            1.0,
            0.0,
            0.0,
            1.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
            ScaleFilter::Area,
        );
        let mut area = vec![0u8; 4];
        assert!(gl.read_target(&area_dst, &mut area));
        assert!(
            area[0] > 100 && area[2] > 100,
            "area should average red and blue {area:?}"
        );

        let red_green_blue = [
            255u8, 0, 0, 255, //
            0, 255, 0, 255, //
            0, 0, 255, 255,
        ];
        let crop_tex = gl.texture_create(3, 1, &red_green_blue);
        let wide = gl.target_new(6, 1);
        for scale_filter in [
            ScaleFilter::Nearest,
            ScaleFilter::Area,
            ScaleFilter::Bilinear,
            ScaleFilter::Bicubic,
        ] {
            gl.bind_target(Some(&wide));
            gl.clear(0.0, 0.0, 0.0, 1.0);
            gl.draw_texture_filtered(
                &wide,
                crop_tex,
                3.0,
                1.0,
                0.0,
                0.0,
                6.0,
                1.0,
                0.0,
                1.0,
                0.0,
                1.0,
                0.0,
                1.0,
                FLAG_OPAQUE,
                1.0,
                scale_filter,
            );
            let mut buf = vec![0u8; 6 * 4];
            assert!(gl.read_target(&wide, &mut buf));
            for pixel in buf.as_chunks::<4>().0 {
                assert!(
                    pixel[0] < 10 && pixel[2] < 10 && pixel[1] > 245,
                    "{scale_filter:?} leaked outside crop: {pixel:?}"
                );
            }
        }
        gl.texture_destroy(tex);
        gl.texture_destroy(crop_tex);
    }

    #[test]
    fn gpu_rect_and_stroke_render_fill_and_alignment() {
        let _gl_guard = gl_test_lock();
        let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
            "/dev/dri/renderD129"
        } else {
            "/dev/dri/renderD128"
        };
        let Ok(gl) = GlEngine::new(render_node) else {
            return;
        };
        gl.make_current();
        let dst = gl.target_new(12, 12);
        let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
            let i = (y * 12 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let render = |draw: &dyn Fn()| -> Vec<u8> {
            gl.bind_target(Some(&dst));
            gl.clear(0.0, 0.0, 0.0, 1.0);
            draw();
            let mut buf = vec![0u8; 12 * 12 * 4];
            assert!(gl.read_target(&dst, &mut buf));
            buf
        };

        let fill = render(&|| {
            gl.draw_rect(&dst, 2.0, 2.0, 8.0, 8.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0);
        });
        let inside = pixel(&fill, 2, 2);
        assert!(
            inside[0] > 240 && inside[1] < 15 && inside[2] < 15,
            "{inside:?}"
        );
        let outside = pixel(&fill, 1, 1);
        assert!(
            outside[0] < 15 && outside[1] < 15 && outside[2] < 15,
            "{outside:?}"
        );

        let alpha = render(&|| {
            gl.draw_rect(&dst, 0.0, 0.0, 4.0, 4.0, 0.0, 1.0, 0.0, 0.0, 0.5, 1.0);
        });
        let half = pixel(&alpha, 2, 2);
        assert!(
            (100..=155).contains(&half[0]),
            "alpha blend should halve red: {half:?}"
        );

        let inside_stroke = render(&|| {
            gl.draw_rect(&dst, 2.0, 2.0, 8.0, 8.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0);
            gl.draw_rect_stroke(
                &dst, 2.0, 2.0, 8.0, 8.0, 0.0, -2.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0,
            );
        });
        let border = pixel(&inside_stroke, 2, 2);
        assert!(border[1] > 240 && border[0] < 15, "{border:?}");
        let center = pixel(&inside_stroke, 6, 6);
        assert!(center[0] > 240 && center[1] < 15, "{center:?}");

        let outside_stroke = render(&|| {
            gl.draw_rect_stroke(
                &dst, 4.0, 4.0, 4.0, 4.0, 0.0, 0.0, 2.0, 0.0, 0.0, 1.0, 1.0, 1.0,
            );
        });
        let outer_ring = pixel(&outside_stroke, 2, 2);
        assert!(outer_ring[2] > 240 && outer_ring[0] < 15, "{outer_ring:?}");
        let outer_limit = pixel(&outside_stroke, 1, 1);
        assert!(
            outer_limit[2] < 15 && outer_limit[0] < 15,
            "{outer_limit:?}"
        );
        let inner = pixel(&outside_stroke, 5, 5);
        assert!(inner[2] < 15 && inner[0] < 15, "{inner:?}");

        let center_stroke = render(&|| {
            gl.draw_rect_stroke(
                &dst, 3.0, 3.0, 6.0, 6.0, 0.0, -1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0,
            );
        });
        let centered = pixel(&center_stroke, 3, 5);
        assert!(centered[2] > 240 && centered[0] < 15, "{centered:?}");
        let centered_out = pixel(&center_stroke, 2, 5);
        assert!(
            centered_out[2] > 240 && centered_out[0] < 15,
            "{centered_out:?}"
        );
        let centered_in = pixel(&center_stroke, 5, 5);
        assert!(
            centered_in[2] < 15 && centered_in[0] < 15,
            "{centered_in:?}"
        );
    }

    #[test]
    fn gpu_rounded_rect_stroke_and_texture_clip_corners() {
        let _gl_guard = gl_test_lock();
        let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
            "/dev/dri/renderD129"
        } else {
            "/dev/dri/renderD128"
        };
        let Ok(gl) = GlEngine::new(render_node) else {
            return;
        };
        gl.make_current();
        let dst = gl.target_new(20, 20);
        let pixel = |buf: &[u8], x: usize, y: usize| -> [u8; 4] {
            let i = (y * 20 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let render = |draw: &dyn Fn()| -> Vec<u8> {
            gl.bind_target(Some(&dst));
            gl.clear(0.0, 0.0, 0.0, 1.0);
            draw();
            let mut buf = vec![0u8; 20 * 20 * 4];
            assert!(gl.read_target(&dst, &mut buf));
            buf
        };

        let fill = render(&|| {
            gl.draw_rect(&dst, 2.0, 2.0, 16.0, 16.0, 8.0, 1.0, 0.0, 0.0, 1.0, 1.0);
        });
        let corner = pixel(&fill, 3, 3);
        assert!(
            corner[0] < 15 && corner[1] < 15 && corner[2] < 15,
            "rounded fill corner not clipped {corner:?}"
        );
        let center = pixel(&fill, 10, 10);
        assert!(
            center[0] > 240 && center[1] < 15,
            "rounded fill center {center:?}"
        );
        let near_corner = pixel(&fill, 6, 6);
        assert!(
            near_corner[0] > 240 && near_corner[1] < 15,
            "rounded fill interior {near_corner:?}"
        );

        let stroke = render(&|| {
            gl.draw_rect_stroke(
                &dst, 4.0, 4.0, 12.0, 12.0, 4.0, -2.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0,
            );
        });
        let outer_corner = pixel(&stroke, 4, 4);
        assert!(
            outer_corner[2] < 15 && outer_corner[1] < 15,
            "rounded stroke corner not clipped {outer_corner:?}"
        );
        let curved = pixel(&stroke, 5, 5);
        assert!(
            curved[2] > 240 && curved[1] < 15,
            "rounded stroke curve {curved:?}"
        );
        let top = pixel(&stroke, 10, 4);
        assert!(
            top[2] > 240 && top[1] < 15,
            "rounded stroke straight edge {top:?}"
        );
        let hollow = pixel(&stroke, 10, 10);
        assert!(
            hollow[2] < 15 && hollow[1] < 15,
            "rounded stroke center {hollow:?}"
        );

        let red = [255u8, 0, 0, 255];
        let tex = gl.texture_create(1, 1, &red);
        let texture = render(&|| {
            gl.draw_texture_filtered(
                &dst,
                tex,
                1.0,
                1.0,
                2.0,
                2.0,
                16.0,
                16.0,
                8.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                FLAG_OPAQUE,
                1.0,
                ScaleFilter::Bilinear,
            );
        });
        let texture_corner = pixel(&texture, 3, 3);
        assert!(
            texture_corner[0] < 15 && texture_corner[1] < 15 && texture_corner[2] < 15,
            "rounded texture corner not clipped {texture_corner:?}"
        );
        let texture_center = pixel(&texture, 10, 10);
        assert!(
            texture_center[0] > 240 && texture_center[1] < 15,
            "rounded texture center {texture_center:?}"
        );
        gl.texture_destroy(tex);
    }

    #[test]
    fn render_scene_draws_placement_fill_and_stroke_without_texture() {
        let _gl_guard = gl_test_lock();
        let mut profile = Profile::default();
        profile.canvas.width = 160;
        profile.canvas.height = 90;
        profile.canvas.fps = 30;
        let kind = SourceKind::Image {
            path: "/nonexistent/camerino-missing.png".into(),
        };
        profile
            .sources
            .push(SourceConfig::new("src-1", "Missing", kind.clone()));
        let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
        placement.x = 20.0;
        placement.y = 10.0;
        placement.w = 80.0;
        placement.h = 60.0;
        placement.fill_enabled = true;
        placement.fill_color = "#ff0000".into();
        placement.stroke_enabled = true;
        placement.stroke_color = "#0000ff".into();
        placement.stroke_width = 10.0;
        placement.stroke_align = StrokeAlign::Inside;
        profile.scenes[0].placements.push(placement);
        let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
            return;
        };
        let scene = engine.profile.scenes[0].clone();
        let dst = engine.gl.target_new(160, 90);
        engine.gl.make_current();
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 160 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let center = pixel(60, 40);
        assert!(center[0] > 240 && center[2] < 15, "fill missing {center:?}");
        let border = pixel(20, 10);
        assert!(
            border[2] > 240 && border[0] < 15,
            "stroke missing {border:?}"
        );
        let outside = pixel(10, 5);
        assert!(outside[0] < 15 && outside[2] < 15, "outside {outside:?}");
    }

    #[test]
    fn render_scene_rounds_solid_color_content_and_stroke_corners() {
        let _gl_guard = gl_test_lock();
        let mut profile = Profile::default();
        profile.canvas.width = 160;
        profile.canvas.height = 90;
        profile.canvas.fps = 30;
        let kind = SourceKind::SolidColor {
            color: "#00ff00".into(),
        };
        profile
            .sources
            .push(SourceConfig::new("src-1", "Green", kind.clone()));
        let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
        placement.x = 20.0;
        placement.y = 10.0;
        placement.w = 80.0;
        placement.h = 60.0;
        placement.stroke_enabled = true;
        placement.stroke_color = "#0000ff".into();
        placement.stroke_width = 10.0;
        placement.stroke_align = StrokeAlign::Inside;
        placement.corner_radius = 30.0;
        profile.scenes[0].placements.push(placement);
        let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
            return;
        };
        let scene = engine.profile.scenes[0].clone();
        let dst = engine.gl.target_new(160, 90);
        engine.gl.make_current();
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 160 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let center = pixel(60, 40);
        assert!(
            center[1] > 240 && center[0] < 15 && center[2] < 15,
            "content missing {center:?}"
        );
        let top_border = pixel(60, 10);
        assert!(
            top_border[2] > 240 && top_border[0] < 15 && top_border[1] < 15,
            "stroke missing {top_border:?}"
        );
        let corner = pixel(20, 10);
        assert!(
            corner[0] < 15 && corner[1] < 15 && corner[2] < 15,
            "rounded corner should be clipped away {corner:?}"
        );
        let inner = pixel(40, 30);
        assert!(
            inner[1] > 240 && inner[0] < 15 && inner[2] < 15,
            "content missing inside rounded corner {inner:?}"
        );
    }

    #[test]
    fn render_scene_ignores_fill_for_solid_color() {
        let _gl_guard = gl_test_lock();
        let mut profile = Profile::default();
        profile.canvas.width = 160;
        profile.canvas.height = 90;
        profile.canvas.fps = 30;
        let kind = SourceKind::SolidColor {
            color: "#00ff00".into(),
        };
        profile
            .sources
            .push(SourceConfig::new("src-1", "Green", kind.clone()));
        let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
        placement.x = 20.0;
        placement.y = 10.0;
        placement.w = 80.0;
        placement.h = 60.0;
        placement.bounds_mode = BoundsMode::Fit;
        placement.bounds_w = 80.0;
        placement.bounds_h = 80.0;
        placement.fill_enabled = true;
        placement.fill_color = "#ff0000".into();
        profile.scenes[0].placements.push(placement);
        let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
            return;
        };
        let scene = engine.profile.scenes[0].clone();
        let dst = engine.gl.target_new(160, 90);
        engine.gl.make_current();
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 160 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let content = pixel(60, 50);
        assert!(
            content[1] > 240 && content[0] < 15,
            "solid color content missing {content:?}"
        );
        let padding = pixel(60, 12);
        assert!(
            padding[0] < 15 && padding[1] < 15 && padding[2] < 15,
            "fill should be ignored for Solid Color {padding:?}"
        );
    }

    #[test]
    fn render_scene_draws_outer_shadow_behind_fill_and_clipped_outside_silhouette() {
        let _gl_guard = gl_test_lock();
        let mut profile = Profile::default();
        profile.canvas.width = 160;
        profile.canvas.height = 90;
        profile.canvas.fps = 30;
        let kind = SourceKind::Image {
            path: "/nonexistent/camerino-missing.png".into(),
        };
        profile
            .sources
            .push(SourceConfig::new("src-1", "Missing", kind.clone()));
        let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
        placement.x = 40.0;
        placement.y = 20.0;
        placement.w = 80.0;
        placement.h = 50.0;
        placement.fill_enabled = true;
        placement.fill_color = "#00ff00".into();
        placement.shadows.push(ShadowConfig {
            enabled: true,
            kind: ShadowKind::Outer,
            color: "#0000ff".into(),
            offset_x: 10.0,
            offset_y: 10.0,
            blur: 0.0,
            spread: 0.0,
        });
        profile.scenes[0].placements.push(placement);
        let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
            return;
        };
        let scene = engine.profile.scenes[0].clone();
        let dst = engine.gl.target_new(160, 90);
        engine.gl.make_current();
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 160 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let inside = pixel(80, 45);
        assert!(
            inside[1] > 240 && inside[2] < 15,
            "fill should cover shadow inside the silhouette {inside:?}"
        );
        let right = pixel(124, 50);
        assert!(
            right[2] > 240 && right[0] < 15 && right[1] < 15,
            "outer shadow missing on the right {right:?}"
        );
        let bottom = pixel(80, 75);
        assert!(
            bottom[2] > 240 && bottom[0] < 15 && bottom[1] < 15,
            "outer shadow missing below {bottom:?}"
        );
        let outside = pixel(35, 15);
        assert!(
            outside[0] < 15 && outside[1] < 15 && outside[2] < 15,
            "shadow should not extend above-left {outside:?}"
        );
    }

    #[test]
    fn render_scene_stacks_inner_shadows_in_list_order() {
        let _gl_guard = gl_test_lock();
        let mut profile = Profile::default();
        profile.canvas.width = 160;
        profile.canvas.height = 90;
        profile.canvas.fps = 30;
        let kind = SourceKind::Image {
            path: "/nonexistent/camerino-missing.png".into(),
        };
        profile
            .sources
            .push(SourceConfig::new("src-1", "Missing", kind.clone()));
        let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
        placement.x = 40.0;
        placement.y = 20.0;
        placement.w = 80.0;
        placement.h = 50.0;
        placement.fill_enabled = true;
        placement.fill_color = "#00ff00".into();
        placement.shadows.push(ShadowConfig {
            enabled: true,
            kind: ShadowKind::Inner,
            color: "#ff0000".into(),
            offset_x: 0.0,
            offset_y: 0.0,
            blur: 0.0,
            spread: 10.0,
        });
        placement.shadows.push(ShadowConfig {
            enabled: true,
            kind: ShadowKind::Inner,
            color: "#0000ff".into(),
            offset_x: 0.0,
            offset_y: 0.0,
            blur: 0.0,
            spread: 3.0,
        });
        profile.scenes[0].placements.push(placement);
        let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
            return;
        };
        let scene = engine.profile.scenes[0].clone();
        let dst = engine.gl.target_new(160, 90);
        engine.gl.make_current();
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 160 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let edge = pixel(41, 45);
        assert!(
            edge[2] > 240 && edge[0] < 15 && edge[1] < 15,
            "second inner shadow should stack over the first {edge:?}"
        );
        let mid_ring = pixel(46, 45);
        assert!(
            mid_ring[0] > 240 && mid_ring[2] < 15 && mid_ring[1] < 15,
            "first inner shadow should remain visible between the rings {mid_ring:?}"
        );
        let center = pixel(80, 45);
        assert!(
            center[1] > 240 && center[0] < 15 && center[2] < 15,
            "inner shadows should leave the center uncovered {center:?}"
        );
        let outside = pixel(35, 45);
        assert!(
            outside[0] < 15 && outside[1] < 15 && outside[2] < 15,
            "inner shadow should stay clipped inside the silhouette {outside:?}"
        );
    }

    #[test]
    fn render_scene_blurs_outer_shadow_with_gaussian_falloff() {
        let _gl_guard = gl_test_lock();
        let mut profile = Profile::default();
        profile.canvas.width = 160;
        profile.canvas.height = 90;
        profile.canvas.fps = 30;
        let kind = SourceKind::Image {
            path: "/nonexistent/camerino-missing.png".into(),
        };
        profile
            .sources
            .push(SourceConfig::new("src-1", "Missing", kind.clone()));
        let mut placement = SourcePlacement::new("src-1", &kind, 160, 90);
        placement.x = 40.0;
        placement.y = 20.0;
        placement.w = 80.0;
        placement.h = 50.0;
        placement.fill_enabled = true;
        placement.fill_color = "#00ff00".into();
        placement.shadows.push(ShadowConfig {
            enabled: true,
            kind: ShadowKind::Outer,
            color: "#0000ff".into(),
            offset_x: 0.0,
            offset_y: 0.0,
            blur: 20.0,
            spread: 0.0,
        });
        profile.scenes[0].placements.push(placement);
        let Ok(engine) = Engine::new(profile, PreviewConfig::default()) else {
            return;
        };
        let scene = engine.profile.scenes[0].clone();
        let dst = engine.gl.target_new(160, 90);
        engine.gl.make_current();
        engine.render_scene(&scene, &dst, 1.0);
        let mut buf = vec![0u8; 160 * 90 * 4];
        assert!(engine.gl.read_target(&dst, &mut buf));
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * 160 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        let near = pixel(125, 45);
        assert!(
            near[2] > 20 && near[2] < 230 && near[0] < 15 && near[1] < 15,
            "blurred shadow should have partial coverage near the edge {near:?}"
        );
        let far = pixel(155, 45);
        assert!(
            far[0] < 15 && far[1] < 15 && far[2] < 15,
            "blurred shadow should fade out away from the edge {far:?}"
        );
        let inside = pixel(80, 45);
        assert!(
            inside[1] > 240 && inside[2] < 15,
            "fill should stay clean inside the silhouette {inside:?}"
        );
    }

    #[test]
    fn gpu_yuv_conversion_preserves_orientation_and_color() {
        let _gl_guard = gl_test_lock();
        let render_node = if std::path::Path::new("/dev/dri/renderD129").exists() {
            "/dev/dri/renderD129"
        } else {
            "/dev/dri/renderD128"
        };
        let Ok(gl) = GlEngine::new(render_node) else {
            return;
        };
        gl.make_current();
        let src = gl.target_new(4, 4);
        let red = [255u8, 0, 0, 255];
        let blue = [0u8, 0, 255, 255];
        let red_tex = gl.texture_create(1, 1, &red);
        let blue_tex = gl.texture_create(1, 1, &blue);
        gl.bind_target(Some(&src));
        gl.clear(0.0, 0.0, 0.0, 1.0);
        gl.draw_texture(
            &src,
            red_tex,
            1.0,
            1.0,
            0.0,
            0.0,
            4.0,
            2.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
        );
        gl.draw_texture(
            &src,
            blue_tex,
            1.0,
            1.0,
            0.0,
            2.0,
            4.0,
            2.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            FLAG_OPAQUE,
            1.0,
        );
        let spec = YuvConversionSpec {
            width: 4,
            height: 4,
            color_space: ColorSpace::Bt709,
            color_range: ColorRange::Limited,
        };
        let check_frame = |frame: &VideoFrame| {
            let data = frame.data();
            assert_eq!(data.len(), 4 * 4 * 3 / 2);
            assert_eq!(data[0], 63, "top red luma");
            assert_eq!(data[12], 32, "bottom blue luma");
            assert_eq!(data[16], 102, "red Cb");
            assert_eq!(data[17], 240, "red Cr");
        };
        let converter = YuvFrameConverter::new(&gl, spec).unwrap();
        let sync_frame = converter.convert_sync(&gl, &src).unwrap();
        check_frame(&sync_frame);

        let mut async_converter = YuvFrameConverter::new(&gl, spec).unwrap();
        let immediate = async_converter.queue(&gl, &src);
        let async_frame = match immediate {
            Some(frame) => frame,
            None => async_converter
                .flush(&gl, Duration::from_secs(1))
                .into_iter()
                .next()
                .expect("queued PBO frame was not flushed"),
        };
        check_frame(&async_frame);
        gl.texture_destroy(red_tex);
        gl.texture_destroy(blue_tex);
    }

    #[test]
    fn reconnect_backoff_grows_and_caps() {
        assert_eq!(reconnect_delay(0), Duration::from_secs(1));
        assert_eq!(reconnect_delay(1), Duration::from_secs(2));
        assert_eq!(reconnect_delay(2), Duration::from_secs(4));
        assert_eq!(reconnect_delay(3), Duration::from_secs(8));
        assert_eq!(reconnect_delay(4), Duration::from_secs(16));
        assert_eq!(reconnect_delay(5), Duration::from_secs(30));
        assert_eq!(reconnect_delay(100), Duration::from_secs(30));
    }

    #[test]
    fn stream_handle_reports_reconnecting_phase() {
        let mut handle = StreamHandle {
            key: String::new(),
            started_at: Instant::now(),
            phase: StreamPhase::Live,
            sink: None,
            sink_id: None,
            stall_timeout: Duration::from_secs(10),
            ladder: vec![6000, 4200, 3000],
            rung: 0,
            audio_bitrate_kbps: 160,
            pressure_since: None,
            stable_since: None,
            adjust_retry_at: None,
        };
        assert!(!handle.is_reconnecting());
        assert_eq!(handle.total_bitrate_kbps(), 6160);
        handle.phase = StreamPhase::Reconnecting {
            attempt: 1,
            next_attempt_at: None,
        };
        assert!(handle.is_reconnecting());
    }

    fn adaptive_test_handle(now: Instant) -> StreamHandle {
        StreamHandle {
            key: String::new(),
            started_at: now,
            phase: StreamPhase::Live,
            sink: None,
            sink_id: None,
            stall_timeout: Duration::from_secs(10),
            ladder: vec![6000, 4200, 3000],
            rung: 0,
            audio_bitrate_kbps: 160,
            pressure_since: None,
            stable_since: None,
            adjust_retry_at: None,
        }
    }

    #[test]
    fn adaptive_controller_uses_hysteresis_and_floor() {
        let t0 = Instant::now();
        let mut handle = adaptive_test_handle(t0);
        assert_eq!(
            handle.update_adaptive(t0, true, false, true, false, false),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(t0, true, false, true, false, true),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(
                t0 + Duration::from_millis(1500),
                true,
                false,
                true,
                false,
                true
            ),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(t0 + Duration::from_secs(2), true, false, true, false, true),
            AdaptiveDecision::Down { immediate: false }
        );
        assert_eq!(
            handle.update_adaptive(t0 + Duration::from_secs(3), true, false, true, true, false),
            AdaptiveDecision::Down { immediate: true }
        );
        handle.rung = 2;
        assert_eq!(
            handle.update_adaptive(t0 + Duration::from_secs(4), true, false, true, true, false),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(t0 + Duration::from_secs(4), true, true, true, true, true),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(t0 + Duration::from_secs(4), false, false, true, true, true),
            AdaptiveDecision::None
        );
        handle.rung = 2;
        assert_eq!(handle.bitrate_kbps(), 3000);
    }

    #[test]
    fn adaptive_controller_ignores_congestion_before_sink_starts() {
        let t0 = Instant::now();
        let mut handle = adaptive_test_handle(t0);
        // Connection setup backlog and blocked waits before the first keyframe
        // reaches the server must not count as upload congestion.
        assert_eq!(
            handle.update_adaptive(t0, true, false, false, true, true),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(t0 + Duration::from_secs(3), true, false, false, true, true),
            AdaptiveDecision::None
        );
        assert!(handle.pressure_since.is_none());
        assert!(handle.stable_since.is_none());
        assert_eq!(handle.rung, 0);
        // Once the sink is live, sustained pressure still lowers the bitrate.
        assert_eq!(
            handle.update_adaptive(t0 + Duration::from_secs(4), true, false, true, false, true),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(t0 + Duration::from_secs(6), true, false, true, false, true),
            AdaptiveDecision::Down { immediate: false }
        );
    }

    #[test]
    fn adaptive_controller_upshifts_after_stable_period() {
        let t0 = Instant::now();
        let mut handle = adaptive_test_handle(t0);
        handle.rung = 1;
        assert_eq!(
            handle.update_adaptive(t0, true, false, true, false, false),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(
                t0 + Duration::from_secs(29),
                true,
                false,
                true,
                false,
                false
            ),
            AdaptiveDecision::None
        );
        assert_eq!(
            handle.update_adaptive(
                t0 + Duration::from_secs(31),
                true,
                false,
                true,
                false,
                false
            ),
            AdaptiveDecision::Up
        );
        handle.adjust_retry_at = Some(t0 + Duration::from_secs(40));
        assert_eq!(
            handle.update_adaptive(
                t0 + Duration::from_secs(35),
                true,
                false,
                true,
                false,
                false
            ),
            AdaptiveDecision::None
        );
    }

    fn transition_test_profile(studio_mode: bool) -> Profile {
        Profile {
            studio_mode,
            scenes: vec![
                SceneConfig::new("scene-1", "Scene 1"),
                SceneConfig::new("scene-2", "Scene 2"),
                SceneConfig::new("scene-3", "Scene 3"),
            ],
            transitions: TransitionsConfig {
                selected: "fade".to_string(),
                fade_duration_ms: 300,
                ..TransitionsConfig::default()
            },
            ..Profile::default()
        }
    }

    fn transition_test_engine(studio_mode: bool) -> Option<Engine> {
        Engine::new(
            transition_test_profile(studio_mode),
            PreviewConfig::default(),
        )
        .ok()
    }

    #[test]
    fn transition_audio_mix_crossfades_and_switches_at_stinger_point() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let fade =
            scene_audio_mix_for_transition(0, 0.5, 150.0, 0, "scene-1".into(), "scene-2".into());
        assert_eq!(fade.from.as_deref(), Some("scene-1"));
        assert_eq!(fade.to.as_deref(), Some("scene-2"));
        assert!((fade.from_gain - half).abs() < 1e-6);
        assert!((fade.to_gain - half).abs() < 1e-6);

        let slide =
            scene_audio_mix_for_transition(1, 0.0, 0.0, 0, "scene-1".into(), "scene-2".into());
        assert_eq!(slide.from_gain, 1.0);
        assert_eq!(slide.to_gain, 0.0);

        let before =
            scene_audio_mix_for_transition(2, 0.5, 400.0, 600, "scene-1".into(), "scene-2".into());
        assert_eq!(before.from.as_deref(), Some("scene-1"));
        assert!(before.to.is_none());
        assert_eq!(before.from_gain, 1.0);

        let after =
            scene_audio_mix_for_transition(2, 0.7, 600.0, 600, "scene-1".into(), "scene-2".into());
        assert!(after.from.is_none());
        assert_eq!(after.to.as_deref(), Some("scene-2"));
        assert_eq!(after.to_gain, 1.0);
    }

    #[test]
    fn non_studio_scene_selection_transitions_and_repeat_is_noop() {
        let _gl_guard = gl_test_lock();
        let Some(mut engine) = transition_test_engine(false) else {
            return;
        };
        engine.select_scene_preview("scene-2").unwrap();
        assert!(engine.transition_active());
        assert_eq!(engine.preview_scene_id, "scene-2");
        assert_eq!(engine.program_scene_id, "scene-1");
        let started = engine.transition.as_ref().unwrap().started;
        let (from, to) = engine.transition_scene_ids();
        assert_eq!((from.as_str(), to.as_str()), ("scene-1", "scene-2"));
        engine.select_scene_preview("scene-2").unwrap();
        assert!(engine.transition_active());
        assert_eq!(engine.transition.as_ref().unwrap().started, started);
        assert_eq!(engine.program_scene_id, "scene-1");
    }

    #[test]
    fn non_studio_transition_survives_profile_edits_and_finishes_on_tick() {
        let _gl_guard = gl_test_lock();
        let Some(mut engine) = transition_test_engine(false) else {
            return;
        };
        engine.select_scene_preview("scene-2").unwrap();
        let mut edited = engine.profile.clone();
        edited.transitions.fade_duration_ms = 900;
        engine.apply_profile(&edited);
        assert!(engine.transition_active());
        assert_eq!(engine.preview_scene_id, "scene-2");
        assert_eq!(engine.program_scene_id, "scene-1");
        match &engine.transition.as_ref().unwrap().kind {
            ActiveTransitionKind::Fade { duration_ms } => assert_eq!(*duration_ms, 300),
            _ => panic!("expected fade transition"),
        }
        let started = engine.transition.as_ref().unwrap().started;
        engine.tick(started + Duration::from_millis(301));
        assert!(!engine.transition_active());
        assert_eq!(engine.program_scene_id, "scene-2");
        assert_eq!(engine.preview_scene_id, "scene-2");
    }

    #[test]
    fn non_studio_scene_change_mid_transition_commits_then_transitions() {
        let _gl_guard = gl_test_lock();
        let Some(mut engine) = transition_test_engine(false) else {
            return;
        };
        engine.select_scene_preview("scene-2").unwrap();
        assert_eq!(engine.scene_change("Scene 3", false).unwrap(), "Scene 3");
        assert_eq!(engine.program_scene_id, "scene-2");
        assert_eq!(engine.preview_scene_id, "scene-3");
        let (from, to) = engine.transition_scene_ids();
        assert_eq!((from.as_str(), to.as_str()), ("scene-2", "scene-3"));
        let started = engine.transition.as_ref().unwrap().started;
        assert_eq!(engine.scene_change("Scene 3", false).unwrap(), "Scene 3");
        assert_eq!(engine.transition.as_ref().unwrap().started, started);
        assert_eq!(engine.program_scene_id, "scene-2");
        assert_eq!(engine.scene_change("Scene 3", true).unwrap(), "Scene 3");
        assert!(!engine.transition_active());
        assert_eq!(engine.program_scene_id, "scene-3");
        assert_eq!(engine.preview_scene_id, "scene-3");
    }

    #[test]
    fn non_studio_failed_stinger_restores_current_scene() {
        let _gl_guard = gl_test_lock();
        let Some(mut engine) = transition_test_engine(false) else {
            return;
        };
        let mut profile = engine.profile.clone();
        profile.transitions.selected = "stinger".to_string();
        profile.transitions.stinger_path = "/nonexistent/camerino-stinger.webm".to_string();
        engine.apply_profile(&profile);
        let err = engine.select_scene_preview("scene-2").unwrap_err();
        assert!(err.contains("not found"), "unexpected error: {err}");
        assert!(!engine.transition_active());
        assert_eq!(engine.program_scene_id, "scene-1");
        assert_eq!(engine.preview_scene_id, "scene-1");
        assert!(engine
            .events
            .iter()
            .any(|event| matches!(event, EngineEvent::Error(_))));
    }

    #[test]
    fn studio_mode_scene_change_still_transitions() {
        let _gl_guard = gl_test_lock();
        let Some(mut engine) = transition_test_engine(true) else {
            return;
        };
        assert_eq!(engine.scene_change("Scene 2", false).unwrap(), "Scene 2");
        assert!(engine.transition_active());
        assert_eq!(engine.preview_scene_id, "scene-2");
        assert_eq!(engine.program_scene_id, "scene-1");
    }
}
