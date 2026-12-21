use crate::secrets::{self, SecretStore};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum WindowClose {
    #[default]
    Background,
    Quit,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TrayConfig {
    #[serde(default = "default_true")]
    pub headless: bool,
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self { headless: true }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GlobalConfig {
    #[serde(default = "default_profile_name")]
    pub active_profile: String,
    #[serde(default)]
    pub on_window_close: WindowClose,
    #[serde(default = "default_true")]
    pub confirm_stream_start: bool,
    #[serde(default)]
    pub tray: TrayConfig,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            active_profile: default_profile_name(),
            on_window_close: WindowClose::Background,
            confirm_stream_start: true,
            tray: TrayConfig::default(),
        }
    }
}

fn default_profile_name() -> String {
    "default".to_string()
}

fn default_true() -> bool {
    true
}

fn default_volume() -> f32 {
    1.0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CanvasConfig {
    #[serde(default = "default_canvas_width")]
    pub width: u32,
    #[serde(default = "default_canvas_height")]
    pub height: u32,
    #[serde(default = "default_canvas_fps")]
    pub fps: u32,
}

fn default_canvas_width() -> u32 {
    1920
}
fn default_canvas_height() -> u32 {
    1080
}
fn default_canvas_fps() -> u32 {
    60
}

impl Default for CanvasConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct SceneConfig {
    pub id: String,
    pub name: String,
    pub placements: Vec<SourcePlacement>,
}

impl SceneConfig {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            placements: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceKind {
    SolidColor {
        #[serde(default = "default_color")]
        color: String,
    },
    Text {
        #[serde(default)]
        text: String,
        #[serde(default = "default_font_family")]
        font_family: String,
        #[serde(default = "default_font_size")]
        font_size: f32,
        #[serde(default = "default_text_color")]
        color: String,
        #[serde(default)]
        max_width: f32,
    },
    Image {
        #[serde(default)]
        path: String,
    },
    Media {
        #[serde(default)]
        path: String,
        #[serde(default, rename = "loop")]
        loop_playback: bool,
    },
    Browser {
        #[serde(default)]
        url: String,
        #[serde(default)]
        css: String,
        #[serde(default)]
        js: String,
        #[serde(default)]
        transparent: bool,
        #[serde(default)]
        muted: bool,
        #[serde(default = "default_browser_width")]
        base_width: u32,
        #[serde(default = "default_browser_height")]
        base_height: u32,
    },
    Monitor {
        #[serde(default)]
        restore_token: Option<String>,
    },
    Window {
        #[serde(default)]
        restore_token: Option<String>,
    },
    Camera {
        #[serde(default)]
        node_id: u32,
        #[serde(default)]
        node_name: String,
    },
}

fn default_color() -> String {
    "#204a87".to_string()
}
fn default_text_color() -> String {
    "#ffffff".to_string()
}
fn default_font_family() -> String {
    "Sans".to_string()
}
fn default_font_size() -> f32 {
    48.0
}
fn default_browser_width() -> u32 {
    1280
}
fn default_browser_height() -> u32 {
    720
}
fn default_opacity() -> f32 {
    1.0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SourceConfig {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub kind: SourceKind,
}

impl SourceConfig {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: SourceKind) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BoundsMode {
    #[default]
    Auto,
    Stretch,
    Fit,
    Cover,
    FillWidth,
    FillHeight,
    MaxOnly,
}

impl BoundsMode {
    pub fn is_active(self) -> bool {
        !matches!(self, BoundsMode::Auto)
    }

    /// Whether `Crop to Bounds` has any effect in this mode, matching OBS:
    /// only Cover, Fill Width and Fill Height can overflow the bounds box.
    pub fn can_crop_to_bounds(self) -> bool {
        matches!(
            self,
            BoundsMode::Cover | BoundsMode::FillWidth | BoundsMode::FillHeight
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HorizontalAlign {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerticalAlign {
    Top,
    #[default]
    Center,
    Bottom,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SourcePlacement {
    pub source_id: String,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    #[serde(default)]
    pub w: f32,
    #[serde(default)]
    pub h: f32,
    #[serde(default)]
    pub crop_left: f32,
    #[serde(default)]
    pub crop_top: f32,
    #[serde(default)]
    pub crop_right: f32,
    #[serde(default)]
    pub crop_bottom: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub bounds_mode: BoundsMode,
    #[serde(default)]
    pub bounds_align_x: HorizontalAlign,
    #[serde(default)]
    pub bounds_align_y: VerticalAlign,
    #[serde(default)]
    pub bounds_w: f32,
    #[serde(default)]
    pub bounds_h: f32,
    #[serde(default)]
    pub crop_to_bounds: bool,
}

impl SourcePlacement {
    pub fn new(
        source_id: impl Into<String>,
        kind: &SourceKind,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Self {
        let (w, h) = match kind {
            SourceKind::Monitor { .. } | SourceKind::Window { .. } | SourceKind::Camera { .. } => {
                (canvas_w as f32, canvas_h as f32)
            }
            SourceKind::SolidColor { .. } => (canvas_w as f32, canvas_h as f32),
            SourceKind::Text { .. } => (640.0, 120.0),
            SourceKind::Image { .. } => (640.0, 360.0),
            SourceKind::Media { .. } => (960.0, 540.0),
            SourceKind::Browser {
                base_width,
                base_height,
                ..
            } => (*base_width as f32, *base_height as f32),
        };
        Self {
            source_id: source_id.into(),
            visible: true,
            x: ((canvas_w as f32 - w) / 2.0).max(0.0),
            y: ((canvas_h as f32 - h) / 2.0).max(0.0),
            w,
            h,
            crop_left: 0.0,
            crop_top: 0.0,
            crop_right: 0.0,
            crop_bottom: 0.0,
            opacity: 1.0,
            bounds_mode: BoundsMode::Auto,
            bounds_align_x: HorizontalAlign::Center,
            bounds_align_y: VerticalAlign::Center,
            bounds_w: 0.0,
            bounds_h: 0.0,
            crop_to_bounds: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FilterConfig {
    NoiseGate {
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_gate_threshold")]
        threshold_db: f32,
        #[serde(default = "default_gate_attack")]
        attack_ms: f32,
        #[serde(default = "default_gate_release")]
        release_ms: f32,
    },
    NoiseSuppression {
        #[serde(default = "default_true")]
        enabled: bool,
    },
    Compressor {
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_comp_threshold")]
        threshold_db: f32,
        #[serde(default = "default_comp_ratio")]
        ratio: f32,
        #[serde(default = "default_comp_attack")]
        attack_ms: f32,
        #[serde(default = "default_comp_release")]
        release_ms: f32,
        #[serde(default)]
        makeup_db: f32,
    },
}

fn default_gate_threshold() -> f32 {
    -40.0
}
fn default_gate_attack() -> f32 {
    5.0
}
fn default_gate_release() -> f32 {
    120.0
}
fn default_comp_threshold() -> f32 {
    -18.0
}
fn default_comp_ratio() -> f32 {
    3.0
}
fn default_comp_attack() -> f32 {
    10.0
}
fn default_comp_release() -> f32 {
    150.0
}

impl FilterConfig {
    pub fn kind_name(&self) -> &'static str {
        match self {
            FilterConfig::NoiseGate { .. } => "Noise Gate",
            FilterConfig::NoiseSuppression { .. } => "Noise Suppression",
            FilterConfig::Compressor { .. } => "Compressor",
        }
    }

    pub fn new_noise_gate() -> Self {
        Self::NoiseGate {
            enabled: true,
            threshold_db: default_gate_threshold(),
            attack_ms: default_gate_attack(),
            release_ms: default_gate_release(),
        }
    }

    pub fn new_noise_suppression() -> Self {
        Self::NoiseSuppression { enabled: true }
    }

    pub fn new_compressor() -> Self {
        Self::Compressor {
            enabled: true,
            threshold_db: default_comp_threshold(),
            ratio: default_comp_ratio(),
            attack_ms: default_comp_attack(),
            release_ms: default_comp_release(),
            makeup_db: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioChannelKind {
    System,
    Microphone,
    Media,
    Browser,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AudioChannelConfig {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: AudioChannelKind,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub monitor: bool,
    #[serde(default)]
    pub filters: Vec<FilterConfig>,
}

impl AudioChannelConfig {
    pub fn new(
        id: String,
        name: String,
        kind: AudioChannelKind,
        device: Option<String>,
        source_id: Option<String>,
    ) -> Self {
        Self {
            id,
            name,
            kind,
            device,
            source_id,
            volume: 1.0,
            muted: false,
            monitor: false,
            filters: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TransitionsConfig {
    #[serde(default = "default_selected_transition")]
    pub selected: String,
    #[serde(default = "default_fade_ms")]
    pub fade_duration_ms: u32,
    #[serde(default = "default_slide_ms")]
    pub slide_duration_ms: u32,
    #[serde(default)]
    pub stinger_path: String,
    #[serde(default)]
    pub stinger_transition_point_ms: u32,
    #[serde(default = "default_true")]
    pub stinger_audio: bool,
}

fn default_selected_transition() -> String {
    "fade".to_string()
}
fn default_fade_ms() -> u32 {
    300
}
fn default_slide_ms() -> u32 {
    300
}

impl Default for TransitionsConfig {
    fn default() -> Self {
        Self {
            selected: default_selected_transition(),
            fade_duration_ms: default_fade_ms(),
            slide_duration_ms: default_slide_ms(),
            stinger_path: String::new(),
            stinger_transition_point_ms: 0,
            stinger_audio: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RecordingConfig {
    #[serde(default)]
    pub directory: String,
    #[serde(default = "default_recording_pattern")]
    pub filename_pattern: String,
    #[serde(default = "default_h264_encoder")]
    pub codec: String,
    #[serde(default = "default_record_cq")]
    pub cq: u32,
    #[serde(default)]
    pub fps: u32,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default = "default_record_audio_kbps")]
    pub audio_bitrate_kbps: u32,
    #[serde(default)]
    pub separate_audio_tracks: bool,
    #[serde(default = "default_true")]
    pub use_stream_encoder: bool,
}

fn default_recording_pattern() -> String {
    "camerino-%Y-%m-%d_%H-%M-%S.mp4".to_string()
}
fn default_h264_encoder() -> String {
    "h264_nvenc".to_string()
}
fn default_record_cq() -> u32 {
    20
}
fn default_record_audio_kbps() -> u32 {
    192
}

impl Default for RecordingConfig {
    fn default() -> Self {
        Self {
            directory: String::new(),
            filename_pattern: default_recording_pattern(),
            codec: default_h264_encoder(),
            cq: default_record_cq(),
            fps: 0,
            width: 0,
            height: 0,
            audio_bitrate_kbps: default_record_audio_kbps(),
            separate_audio_tracks: false,
            use_stream_encoder: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StreamConfig {
    #[serde(default)]
    pub url: String,
    // Legacy plaintext key read from older profiles. It is only kept until it can be
    // migrated into the desktop keyring; once empty it is never serialized.
    #[serde(default, rename = "key", skip_serializing_if = "String::is_empty")]
    pub legacy_key: String,
    #[serde(default = "default_h264_encoder")]
    pub codec: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub fps: u32,
    #[serde(default = "default_stream_kbps")]
    pub bitrate_kbps: u32,
    #[serde(default = "default_keyframe_seconds")]
    pub keyframe_seconds: u32,
    #[serde(default = "default_stream_audio_kbps")]
    pub audio_bitrate_kbps: u32,
}

fn default_stream_kbps() -> u32 {
    6000
}
fn default_keyframe_seconds() -> u32 {
    2
}
fn default_stream_audio_kbps() -> u32 {
    160
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            legacy_key: String::new(),
            codec: default_h264_encoder(),
            width: 0,
            height: 0,
            fps: 0,
            bitrate_kbps: default_stream_kbps(),
            keyframe_seconds: default_keyframe_seconds(),
            audio_bitrate_kbps: default_stream_audio_kbps(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(from = "ProfileDe")]
pub struct Profile {
    #[serde(default)]
    pub sources: Vec<SourceConfig>,
    #[serde(default)]
    pub canvas: CanvasConfig,
    #[serde(default = "default_true")]
    pub studio_mode: bool,
    #[serde(default = "default_scenes")]
    pub scenes: Vec<SceneConfig>,
    #[serde(default)]
    pub audio_channels: Vec<AudioChannelConfig>,
    #[serde(default = "default_volume")]
    pub master_volume: f32,
    #[serde(default)]
    pub master_muted: bool,
    #[serde(default)]
    pub transitions: TransitionsConfig,
    #[serde(default)]
    pub recording: RecordingConfig,
    #[serde(default)]
    pub stream: StreamConfig,
}

fn default_scenes() -> Vec<SceneConfig> {
    vec![SceneConfig::new("scene-1", "Scene 1")]
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            canvas: CanvasConfig::default(),
            studio_mode: true,
            scenes: default_scenes(),
            audio_channels: Vec::new(),
            master_volume: 1.0,
            master_muted: false,
            transitions: TransitionsConfig::default(),
            recording: RecordingConfig::default(),
            stream: StreamConfig::default(),
        }
    }
}

#[derive(Deserialize)]
struct ProfileDe {
    #[serde(default)]
    canvas: CanvasConfig,
    #[serde(default = "default_true")]
    studio_mode: bool,
    #[serde(default)]
    sources: Vec<SourceConfig>,
    #[serde(default = "default_scene_de_list")]
    scenes: Vec<SceneDe>,
    #[serde(default)]
    audio_channels: Vec<AudioChannelConfig>,
    #[serde(default = "default_volume")]
    master_volume: f32,
    #[serde(default)]
    master_muted: bool,
    #[serde(default)]
    transitions: TransitionsConfig,
    #[serde(default)]
    recording: RecordingConfig,
    #[serde(default)]
    stream: StreamConfig,
}

#[derive(Deserialize)]
struct SceneDe {
    id: String,
    name: String,
    #[serde(default)]
    placements: Vec<SourcePlacement>,
    #[serde(default)]
    sources: Vec<LegacySourceConfig>,
}

#[derive(Deserialize)]
struct LegacySourceConfig {
    id: String,
    name: String,
    #[serde(default = "default_true")]
    visible: bool,
    #[serde(default)]
    x: f32,
    #[serde(default)]
    y: f32,
    #[serde(default)]
    w: f32,
    #[serde(default)]
    h: f32,
    #[serde(default)]
    crop_left: f32,
    #[serde(default)]
    crop_top: f32,
    #[serde(default)]
    crop_right: f32,
    #[serde(default)]
    crop_bottom: f32,
    #[serde(default = "default_opacity")]
    opacity: f32,
    #[serde(flatten)]
    kind: SourceKind,
}

fn default_scene_de_list() -> Vec<SceneDe> {
    vec![SceneDe {
        id: "scene-1".to_string(),
        name: "Scene 1".to_string(),
        placements: Vec::new(),
        sources: Vec::new(),
    }]
}

impl From<ProfileDe> for Profile {
    fn from(de: ProfileDe) -> Self {
        let mut sources: Vec<SourceConfig> = Vec::new();
        let mut known_sources: HashSet<String> = HashSet::new();
        for src in de.sources {
            if known_sources.insert(src.id.clone()) {
                sources.push(src);
            }
        }
        let mut scenes = Vec::with_capacity(de.scenes.len());
        for scene in de.scenes {
            let mut placements = scene.placements;
            // Legacy profiles stored each source inline in its scene. Promote the
            // first definition of each source id to the profile and keep a placement.
            for legacy in scene.sources {
                let source_id = legacy.id;
                if known_sources.insert(source_id.clone()) {
                    sources.push(SourceConfig::new(
                        source_id.clone(),
                        legacy.name,
                        legacy.kind,
                    ));
                }
                placements.push(SourcePlacement {
                    source_id,
                    visible: legacy.visible,
                    x: legacy.x,
                    y: legacy.y,
                    w: legacy.w,
                    h: legacy.h,
                    crop_left: legacy.crop_left,
                    crop_top: legacy.crop_top,
                    crop_right: legacy.crop_right,
                    crop_bottom: legacy.crop_bottom,
                    opacity: legacy.opacity,
                    bounds_mode: BoundsMode::Auto,
                    bounds_align_x: HorizontalAlign::Center,
                    bounds_align_y: VerticalAlign::Center,
                    bounds_w: 0.0,
                    bounds_h: 0.0,
                    crop_to_bounds: false,
                });
            }
            scenes.push(SceneConfig {
                id: scene.id,
                name: scene.name,
                placements,
            });
        }
        let mut profile = Self {
            sources,
            canvas: de.canvas,
            studio_mode: de.studio_mode,
            scenes,
            audio_channels: de.audio_channels,
            master_volume: de.master_volume,
            master_muted: de.master_muted,
            transitions: de.transitions,
            recording: de.recording,
            stream: de.stream,
        };
        profile.normalize();
        profile
    }
}

impl Profile {
    pub fn scene(&self, id: &str) -> Option<&SceneConfig> {
        self.scenes.iter().find(|s| s.id == id)
    }

    pub fn scene_mut(&mut self, id: &str) -> Option<&mut SceneConfig> {
        self.scenes.iter_mut().find(|s| s.id == id)
    }

    pub fn source(&self, id: &str) -> Option<&SourceConfig> {
        self.sources.iter().find(|s| s.id == id)
    }

    pub fn source_mut(&mut self, id: &str) -> Option<&mut SourceConfig> {
        self.sources.iter_mut().find(|s| s.id == id)
    }

    pub fn source_scene_count(&self, source_id: &str) -> usize {
        self.scenes
            .iter()
            .filter(|scene| scene.placements.iter().any(|p| p.source_id == source_id))
            .count()
    }

    pub fn scene_has_source(&self, scene_id: &str, source_id: &str) -> bool {
        self.scene(scene_id)
            .map(|scene| scene.placements.iter().any(|p| p.source_id == source_id))
            .unwrap_or(false)
    }

    /// Removes a Source Placement from one scene. When it was the last
    /// placement of that Source, deletes the Source and its audio channels.
    /// Returns true when the Source itself was deleted.
    pub fn remove_placement(&mut self, scene_id: &str, source_id: &str) -> bool {
        if let Some(scene) = self.scene_mut(scene_id) {
            scene.placements.retain(|p| p.source_id != source_id);
        }
        let still_used = self
            .scenes
            .iter()
            .any(|scene| scene.placements.iter().any(|p| p.source_id == source_id));
        if still_used || self.source(source_id).is_none() {
            return false;
        }
        self.sources.retain(|s| s.id != source_id);
        self.audio_channels
            .retain(|c| c.source_id.as_deref() != Some(source_id));
        true
    }

    /// Drops Sources without any placement, along with their audio channels.
    pub fn prune_orphan_sources(&mut self) {
        let used: HashSet<String> = self
            .scenes
            .iter()
            .flat_map(|scene| scene.placements.iter().map(|p| p.source_id.clone()))
            .collect();
        self.sources.retain(|s| used.contains(&s.id));
        let remaining: HashSet<String> = self.sources.iter().map(|s| s.id.clone()).collect();
        self.audio_channels.retain(|c| {
            c.source_id
                .as_ref()
                .map(|id| remaining.contains(id))
                .unwrap_or(true)
        });
    }

    /// Enforces uniqueness invariants on a loaded profile: unique source ids,
    /// at most one placement per Source and Scene, no orphan Sources, and no
    /// audio channels referencing missing Sources.
    pub fn normalize(&mut self) {
        let mut seen_sources = HashSet::new();
        self.sources.retain(|s| seen_sources.insert(s.id.clone()));
        let source_ids: HashSet<String> = self.sources.iter().map(|s| s.id.clone()).collect();
        for scene in &mut self.scenes {
            let mut seen_in_scene = HashSet::new();
            scene.placements.retain(|p| {
                source_ids.contains(&p.source_id) && seen_in_scene.insert(p.source_id.clone())
            });
            for placement in &mut scene.placements {
                if placement.bounds_mode.is_active() {
                    if !(placement.bounds_w.is_finite() && placement.bounds_w > 0.0) {
                        placement.bounds_w = if placement.w.is_finite() && placement.w > 0.0 {
                            placement.w
                        } else {
                            1.0
                        };
                    }
                    if !(placement.bounds_h.is_finite() && placement.bounds_h > 0.0) {
                        placement.bounds_h = if placement.h.is_finite() && placement.h > 0.0 {
                            placement.h
                        } else {
                            1.0
                        };
                    }
                }
            }
        }
        self.prune_orphan_sources();
    }

    pub fn ensure_browser_channel(&mut self) {
        if !self
            .audio_channels
            .iter()
            .any(|c| c.kind == AudioChannelKind::Browser)
        {
            self.audio_channels.push(AudioChannelConfig::new(
                "browser".to_string(),
                "Browser".to_string(),
                AudioChannelKind::Browser,
                Some("camerino_browser.monitor".to_string()),
                None,
            ));
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CAMERINO_CONFIG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("camerino");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".config").join("camerino")
}

pub fn global_config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn profiles_dir() -> PathBuf {
    config_dir().join("profiles")
}

pub fn profile_path(name: &str) -> Result<PathBuf, String> {
    let name = sanitize_profile_name(name)?;
    Ok(profiles_dir().join(format!("{name}.toml")))
}

pub fn sanitize_profile_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Profile name cannot be empty".to_string());
    }
    let mut out = String::new();
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == ' ' {
            out.push(if ch == ' ' { '-' } else { ch });
        } else {
            return Err("Profile names may contain only letters, digits, '-' and '_'".to_string());
        }
    }
    if out.len() > 64 {
        return Err("Profile name is too long".to_string());
    }
    Ok(out)
}

fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("tmp")
    ));
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("Failed to write {}: {e}", tmp.display()))?;
        file.write_all(content.as_bytes())
            .map_err(|e| format!("Failed to write {}: {e}", tmp.display()))?;
        file.sync_all().ok();
    }
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, path).map_err(|e| format!("Failed to replace {}: {e}", path.display()))?;
    Ok(())
}

pub fn save_global(global: &GlobalConfig) -> Result<(), String> {
    let text = toml::to_string_pretty(global).map_err(|e| e.to_string())?;
    atomic_write(&global_config_path(), &text)
}

pub fn load_global() -> GlobalConfig {
    let path = global_config_path();
    match fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).unwrap_or_default(),
        Err(_) => GlobalConfig::default(),
    }
}

pub fn list_profiles() -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir(profiles_dir()) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    names.push(stem.to_string());
                }
            }
        }
    }
    names.sort();
    names
}

pub fn load_profile(name: &str) -> Result<Profile, String> {
    let name = sanitize_profile_name(name)?;
    let path = profile_path(&name)?;
    let text = fs::read_to_string(&path).map_err(|_| format!("Profile '{name}' does not exist"))?;
    toml::from_str(&text).map_err(|e| format!("Invalid profile '{name}': {e}"))
}

pub fn save_profile(name: &str, profile: &Profile) -> Result<(), String> {
    let name = sanitize_profile_name(name)?;
    let path = profile_path(&name)?;
    let text = toml::to_string_pretty(profile).map_err(|e| e.to_string())?;
    atomic_write(&path, &text)
}

pub fn profile_exists(name: &str) -> bool {
    profile_path(name).map(|p| p.exists()).unwrap_or(false)
}

/// Moves a legacy plaintext stream key from the profile into the secret store and
/// rewrites the profile without it. On failure the key stays untouched in memory and
/// on disk so a later load can retry it.
pub fn migrate_legacy_key(
    store: &dyn SecretStore,
    name: &str,
    profile: &mut Profile,
) -> Result<(), String> {
    let key = profile.stream.legacy_key.trim().to_string();
    if key.is_empty() {
        return Ok(());
    }
    store.set(name, &key).map_err(|e| {
        format!("Cannot migrate stream key for profile '{name}' to the desktop keyring: {e}")
    })?;
    profile.stream.legacy_key.clear();
    if let Err(e) = save_profile(name, profile) {
        profile.stream.legacy_key = key;
        return Err(format!(
            "Stream key was stored in the desktop keyring, but profile '{name}' could not be saved: {e}"
        ));
    }
    Ok(())
}

pub fn create_profile(name: &str, profile: &Profile) -> Result<String, String> {
    create_profile_with_store(&secrets::KeyringStore, name, profile)
}

fn create_profile_with_store(
    store: &dyn SecretStore,
    name: &str,
    profile: &Profile,
) -> Result<String, String> {
    let name = sanitize_profile_name(name)?;
    if profile_exists(&name) {
        return Err(format!("Profile '{name}' already exists"));
    }
    store
        .delete(&name)
        .map_err(|e| format!("Cannot create profile '{name}': {e}"))?;
    save_profile(&name, profile)?;
    Ok(name)
}

pub fn duplicate_profile(from: &str, to: &str) -> Result<String, String> {
    duplicate_profile_with_store(&secrets::KeyringStore, from, to)
}

fn duplicate_profile_with_store(
    store: &dyn SecretStore,
    from: &str,
    to: &str,
) -> Result<String, String> {
    let from = sanitize_profile_name(from)?;
    let to = sanitize_profile_name(to)?;
    if profile_exists(&to) {
        return Err(format!("Profile '{to}' already exists"));
    }
    let mut profile = load_profile(&from)?;
    migrate_legacy_key(store, &from, &mut profile)?;
    let key = store
        .get(&from)
        .map_err(|e| format!("Cannot read stream key for profile '{from}': {e}"))?;
    match &key {
        Some(key) => store
            .set(&to, key)
            .map_err(|e| format!("Cannot save stream key for profile '{to}': {e}"))?,
        None => store
            .delete(&to)
            .map_err(|e| format!("Cannot prepare profile '{to}': {e}"))?,
    }
    if let Err(e) = save_profile(&to, &profile) {
        if key.is_some() {
            let _ = store.delete(&to);
        }
        return Err(e);
    }
    Ok(to)
}

pub fn rename_profile(old: &str, new: &str) -> Result<String, String> {
    rename_profile_with_store(&secrets::KeyringStore, old, new)
}

fn rename_profile_with_store(
    store: &dyn SecretStore,
    old: &str,
    new: &str,
) -> Result<String, String> {
    let old = sanitize_profile_name(old)?;
    let new = sanitize_profile_name(new)?;
    if old == new {
        return Ok(new);
    }
    if !profile_exists(&old) {
        return Err(format!("Profile '{old}' does not exist"));
    }
    if profile_exists(&new) {
        return Err(format!("Profile '{new}' already exists"));
    }
    let mut profile = load_profile(&old)?;
    migrate_legacy_key(store, &old, &mut profile)?;
    let key = store
        .get(&old)
        .map_err(|e| format!("Cannot read stream key for profile '{old}': {e}"))?;
    match &key {
        Some(key) => store
            .set(&new, key)
            .map_err(|e| format!("Cannot move stream key for profile '{old}': {e}"))?,
        None => store
            .delete(&new)
            .map_err(|e| format!("Cannot rename profile '{old}': {e}"))?,
    }
    if let Err(e) = save_profile(&new, &profile) {
        if key.is_some() {
            let _ = store.delete(&new);
        }
        return Err(e);
    }
    let old_path = profile_path(&old)?;
    if key.is_some() {
        if let Err(e) = store.delete(&old) {
            let _ = fs::remove_file(profile_path(&new)?);
            let _ = store.delete(&new);
            return Err(format!("Cannot move stream key for profile '{old}': {e}"));
        }
    }
    if let Err(e) = fs::remove_file(&old_path) {
        if let Some(key) = &key {
            let _ = store.set(&old, key);
            let _ = store.delete(&new);
        }
        let _ = fs::remove_file(profile_path(&new)?);
        return Err(format!("Failed to remove old profile file: {e}"));
    }
    if load_global().active_profile == old {
        let mut global = load_global();
        global.active_profile = new.clone();
        save_global(&global)?;
    }
    Ok(new)
}

pub fn delete_profile(name: &str) -> Result<(), String> {
    delete_profile_with_store(&secrets::KeyringStore, name)
}

fn delete_profile_with_store(store: &dyn SecretStore, name: &str) -> Result<(), String> {
    let name = sanitize_profile_name(name)?;
    if profiles_dir().join(format!("{name}.toml")).exists() {
        if load_global().active_profile == name {
            return Err("Cannot delete the active profile".to_string());
        }
        if list_profiles().len() <= 1 {
            return Err("Cannot delete the last profile".to_string());
        }
        store
            .delete(&name)
            .map_err(|e| format!("Cannot delete stream key for profile '{name}': {e}"))?;
        fs::remove_file(profile_path(&name)?).map_err(|e| e.to_string())?;
        Ok(())
    } else {
        Err(format!("Profile '{name}' does not exist"))
    }
}

/// Ensures config directory, global config and at least one valid active profile exist.
pub fn init_config() -> Result<(GlobalConfig, Profile), String> {
    fs::create_dir_all(profiles_dir()).map_err(|e| e.to_string())?;
    let mut global = load_global();
    if !global_config_path().exists() {
        save_global(&global)?;
    }
    if list_profiles().is_empty() {
        let profile = Profile::default();
        save_profile("default", &profile)?;
        global.active_profile = "default".to_string();
        save_global(&global)?;
        return Ok((global, profile));
    }
    if !profile_exists(&global.active_profile) {
        let names = list_profiles();
        global.active_profile = names
            .first()
            .cloned()
            .unwrap_or_else(|| "default".to_string());
        save_global(&global)?;
    }
    let profile = load_profile(&global.active_profile)?;
    Ok((global, profile))
}

pub fn set_active_profile(name: &str) -> Result<(), String> {
    let name = sanitize_profile_name(name)?;
    if !profile_exists(&name) {
        return Err(format!("Profile '{name}' does not exist"));
    }
    let mut global = load_global();
    global.active_profile = name;
    save_global(&global)
}

pub fn xdg_videos_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    let config = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(&home).join(".config"));
    if let Ok(text) = fs::read_to_string(config.join("user-dirs.dirs")) {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("XDG_VIDEOS_DIR=") {
                let value = rest.trim().trim_matches('"');
                let value = value.replace("$HOME", &home);
                if !value.is_empty() {
                    return PathBuf::from(value);
                }
            }
        }
    }
    PathBuf::from(home).join("Videos")
}

pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(rest)
    } else if path == "~" {
        PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string()))
    } else {
        PathBuf::from(path)
    }
}

pub fn recording_directory(rec: &RecordingConfig) -> PathBuf {
    if rec.directory.trim().is_empty() {
        xdg_videos_dir().join("camerino")
    } else {
        expand_tilde(rec.directory.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_profile_roundtrip() {
        let profile = Profile::default();
        let text = toml::to_string_pretty(&profile).unwrap();
        let parsed: Profile = toml::from_str(&text).unwrap();
        assert_eq!(profile, parsed);
        assert!(parsed.studio_mode);
        assert_eq!(parsed.scenes[0].name, "Scene 1");
        assert_eq!(parsed.canvas.width, 1920);
        assert_eq!(parsed.recording.codec, "h264_nvenc");
        assert_eq!(parsed.recording.fps, 0);
        assert!(parsed.recording.use_stream_encoder);
        assert_eq!(parsed.stream.width, 0);
        assert_eq!(parsed.stream.height, 0);
        assert_eq!(parsed.stream.fps, 0);
        assert_eq!(parsed.stream.bitrate_kbps, 6000);

        let legacy_text = text.replace("use_stream_encoder = true\n", "");
        let legacy: Profile = toml::from_str(&legacy_text).unwrap();
        assert!(legacy.recording.use_stream_encoder);

        let disabled_text = text.replace("use_stream_encoder = true", "use_stream_encoder = false");
        let disabled: Profile = toml::from_str(&disabled_text).unwrap();
        assert!(!disabled.recording.use_stream_encoder);
    }

    #[test]
    fn global_config_confirm_stream_start_defaults_and_roundtrips() {
        let legacy: GlobalConfig = toml::from_str(
            "active_profile = \"default\"\non_window_close = \"background\"\n[tray]\nheadless = true\n",
        )
        .unwrap();
        assert!(legacy.confirm_stream_start);

        let disabled: GlobalConfig =
            toml::from_str("active_profile = \"default\"\nconfirm_stream_start = false\n").unwrap();
        assert!(!disabled.confirm_stream_start);

        let text = toml::to_string_pretty(&GlobalConfig::default()).unwrap();
        assert!(text.contains("confirm_stream_start = true"));
        let roundtrip: GlobalConfig = toml::from_str(&text).unwrap();
        assert_eq!(roundtrip, GlobalConfig::default());
    }

    #[test]
    fn sources_and_filters_roundtrip() {
        let mut profile = Profile::default();
        let color_kind = SourceKind::SolidColor {
            color: "#112233".into(),
        };
        profile
            .sources
            .push(SourceConfig::new("src-1", "Background", color_kind.clone()));
        let mut color_placement = SourcePlacement::new("src-1", &color_kind, 1920, 1080);
        color_placement.opacity = 0.5;
        profile.scenes[0].placements.push(color_placement);
        profile.scenes.push(SceneConfig::new("scene-2", "Scene 2"));
        profile.scenes[1]
            .placements
            .push(SourcePlacement::new("src-1", &color_kind, 1920, 1080));
        let browser_kind = SourceKind::Browser {
            url: "https://example.com".into(),
            css: "body { background: transparent; }".into(),
            js: "console.log('hi')".into(),
            transparent: true,
            muted: true,
            base_width: 1280,
            base_height: 720,
        };
        profile
            .sources
            .push(SourceConfig::new("src-2", "Browser", browser_kind.clone()));
        profile.scenes[0]
            .placements
            .push(SourcePlacement::new("src-2", &browser_kind, 1920, 1080));
        profile.audio_channels.push(AudioChannelConfig::new(
            "mic".into(),
            "Microphone".into(),
            AudioChannelKind::Microphone,
            Some("alsa_input.usb".into()),
            None,
        ));
        profile.audio_channels[0]
            .filters
            .push(FilterConfig::new_noise_gate());
        profile.audio_channels[0]
            .filters
            .push(FilterConfig::new_noise_suppression());
        profile.audio_channels[0]
            .filters
            .push(FilterConfig::new_compressor());
        let text = toml::to_string_pretty(&profile).unwrap();
        assert!(text.contains("[[sources]]"));
        assert!(text.contains("[[scenes.placements]]"));
        assert!(!text.contains("[[scenes.sources]]"));
        let parsed: Profile = toml::from_str(&text).unwrap();
        assert_eq!(profile, parsed);
    }

    #[test]
    fn default_placement_matches_source_type() {
        let text_kind = SourceKind::Text {
            text: "Camerino".into(),
            font_family: "Sans".into(),
            font_size: 72.0,
            color: "#ffffff".into(),
            max_width: 0.0,
        };
        let placement = SourcePlacement::new("src-text", &text_kind, 1920, 1080);
        assert_eq!((placement.w, placement.h), (640.0, 120.0));
        assert_eq!((placement.x, placement.y), (640.0, 480.0));
        assert!(placement.visible);
        assert_eq!(placement.opacity, 1.0);
        assert_eq!(placement.crop_left, 0.0);
        assert_eq!(placement.bounds_mode, BoundsMode::Auto);
        assert_eq!(placement.bounds_align_x, HorizontalAlign::Center);
        assert_eq!(placement.bounds_align_y, VerticalAlign::Center);
        assert!(!placement.crop_to_bounds);
    }

    #[test]
    fn legacy_inline_sources_migrate_to_profile_sources_and_placements() {
        let legacy = r##"
canvas = { width = 1280, height = 720, fps = 30 }
studio_mode = true

[[scenes]]
id = "scene-1"
name = "Scene 1"

[[scenes.sources]]
id = "src-1"
name = "Backdrop"
visible = true
x = 10.0
y = 20.0
w = 1280.0
h = 720.0
opacity = 0.5
type = "solid_color"
color = "#112233"

[[scenes]]
id = "scene-2"
name = "Scene 2"

[[scenes.sources]]
id = "src-1"
name = "Duplicate definition"
x = 100.0
y = 50.0
w = 640.0
h = 360.0
type = "solid_color"
color = "#445566"

[[scenes.sources]]
id = "src-2"
name = "Clip"
x = 0.0
y = 0.0
w = 960.0
h = 540.0
type = "media"
path = "/tmp/clip.mp4"

[[audio_channels]]
id = "audio-1"
name = "Clip"
type = "media"
source_id = "src-2"
"##;
        let parsed: Profile = toml::from_str(legacy).unwrap();
        assert_eq!(parsed.sources.len(), 2);
        let backdrop = parsed.source("src-1").unwrap();
        assert_eq!(backdrop.name, "Backdrop");
        assert_eq!(
            backdrop.kind,
            SourceKind::SolidColor {
                color: "#112233".into()
            }
        );
        assert_eq!(parsed.scenes[0].placements.len(), 1);
        assert_eq!(parsed.scenes[0].placements[0].x, 10.0);
        assert_eq!(parsed.scenes[0].placements[0].opacity, 0.5);
        assert_eq!(parsed.scenes[1].placements.len(), 2);
        assert_eq!(parsed.scenes[1].placements[0].source_id, "src-1");
        assert_eq!(parsed.scenes[1].placements[0].x, 100.0);
        assert_eq!(parsed.scenes[1].placements[0].w, 640.0);
        assert_eq!(parsed.scenes[1].placements[1].source_id, "src-2");
        assert_eq!(parsed.source_scene_count("src-2"), 1);
        assert_eq!(parsed.audio_channels.len(), 1);

        let migrated = toml::to_string_pretty(&parsed).unwrap();
        assert!(migrated.contains("[[sources]]"));
        assert!(migrated.contains("[[scenes.placements]]"));
        assert!(!migrated.contains("[[scenes.sources]]"));
        let reparsed: Profile = toml::from_str(&migrated).unwrap();
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn removing_placement_keeps_shared_source_until_last_scene() {
        let mut profile = Profile::default();
        profile.scenes.push(SceneConfig::new("scene-2", "Scene 2"));
        let media_kind = SourceKind::Media {
            path: "/tmp/clip.mp4".into(),
            loop_playback: true,
        };
        profile
            .sources
            .push(SourceConfig::new("src-media", "Clip", media_kind.clone()));
        profile.audio_channels.push(AudioChannelConfig::new(
            "audio-1".into(),
            "Clip".to_string(),
            AudioChannelKind::Media,
            None,
            Some("src-media".to_string()),
        ));
        profile.scenes[0].placements.push(SourcePlacement::new(
            "src-media",
            &media_kind,
            1920,
            1080,
        ));
        profile.scenes[1].placements.push(SourcePlacement::new(
            "src-media",
            &media_kind,
            1920,
            1080,
        ));
        assert_eq!(profile.source_scene_count("src-media"), 2);

        assert!(!profile.remove_placement("scene-1", "src-media"));
        assert!(profile.source("src-media").is_some());
        assert!(profile.scene_has_source("scene-2", "src-media"));
        assert_eq!(profile.source_scene_count("src-media"), 1);
        assert_eq!(profile.audio_channels.len(), 1);

        assert!(profile.remove_placement("scene-2", "src-media"));
        assert!(profile.source("src-media").is_none());
        assert!(profile.audio_channels.is_empty());
    }

    #[test]
    fn prune_orphan_sources_drops_unused_source_and_channel() {
        let mut profile = Profile::default();
        profile.scenes.push(SceneConfig::new("scene-2", "Scene 2"));
        let media_kind = SourceKind::Media {
            path: "/tmp/clip.mp4".into(),
            loop_playback: false,
        };
        profile
            .sources
            .push(SourceConfig::new("src-media", "Clip", media_kind.clone()));
        profile.audio_channels.push(AudioChannelConfig::new(
            "audio-1".into(),
            "Clip".to_string(),
            AudioChannelKind::Media,
            None,
            Some("src-media".to_string()),
        ));
        profile.scenes[1].placements.push(SourcePlacement::new(
            "src-media",
            &media_kind,
            1920,
            1080,
        ));

        profile.scenes.retain(|scene| scene.id != "scene-2");
        profile.prune_orphan_sources();
        assert!(profile.source("src-media").is_none());
        assert!(profile.audio_channels.is_empty());
    }

    #[test]
    fn sanitize_profile_name_rules() {
        assert_eq!(sanitize_profile_name("My Profile").unwrap(), "My-Profile");
        assert!(sanitize_profile_name("").is_err());
        assert!(sanitize_profile_name("../evil").is_err());
        assert!(sanitize_profile_name("a/b").is_err());
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct TempConfigDir {
        previous: Option<std::ffi::OsString>,
        path: PathBuf,
    }

    impl TempConfigDir {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "camerino-test-{}-{}-{}",
                std::process::id(),
                tag,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let path = std::env::temp_dir().join(unique);
            fs::create_dir_all(&path).unwrap();
            let previous = std::env::var_os("CAMERINO_CONFIG_DIR");
            std::env::set_var("CAMERINO_CONFIG_DIR", &path);
            Self { previous, path }
        }
    }

    impl Drop for TempConfigDir {
        fn drop(&mut self) {
            match &self.previous {
                Some(prev) => std::env::set_var("CAMERINO_CONFIG_DIR", prev),
                None => std::env::remove_var("CAMERINO_CONFIG_DIR"),
            }
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_legacy_profile(name: &str, key: &str) {
        fs::create_dir_all(profiles_dir()).unwrap();
        let text = format!("[stream]\nurl = \"rtmp://example.invalid/app\"\nkey = \"{key}\"\n");
        fs::write(profile_path(name).unwrap(), text).unwrap();
    }

    #[test]
    fn default_profile_toml_has_no_stream_key_field() {
        let text = toml::to_string_pretty(&Profile::default()).unwrap();
        assert!(!text.lines().any(|l| l.trim_start().starts_with("key =")));
        assert!(!text.contains("\"key\""));
    }

    #[test]
    fn legacy_stream_key_is_migrated_out_of_profile() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = TempConfigDir::new("migrate");
        let store = crate::secrets::MemoryStore::default();
        write_legacy_profile("work", "top-secret-key");
        let mut profile = load_profile("work").unwrap();
        assert_eq!(profile.stream.legacy_key, "top-secret-key");

        // Saving while migration is pending must not lose the plaintext key.
        save_profile("work", &profile).unwrap();
        assert!(fs::read_to_string(profile_path("work").unwrap())
            .unwrap()
            .contains("top-secret-key"));

        migrate_legacy_key(&store, "work", &mut profile).unwrap();
        assert_eq!(
            store.get("work").unwrap().as_deref(),
            Some("top-secret-key")
        );
        assert!(profile.stream.legacy_key.is_empty());
        let text = fs::read_to_string(profile_path("work").unwrap()).unwrap();
        assert!(!text.contains("top-secret-key"));
        assert!(!text.lines().any(|l| l.trim_start().starts_with("key =")));
        let reloaded = load_profile("work").unwrap();
        assert!(reloaded.stream.legacy_key.is_empty());
    }

    #[test]
    fn failed_migration_keeps_plaintext_for_retry() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = TempConfigDir::new("migrate-fail");
        let store = crate::secrets::MemoryStore::default();
        store.fail.set(true);
        write_legacy_profile("work", "top-secret-key");
        let mut profile = load_profile("work").unwrap();
        let err = migrate_legacy_key(&store, "work", &mut profile).unwrap_err();
        assert!(err.contains("keyring unavailable"));
        assert_eq!(profile.stream.legacy_key, "top-secret-key");
        assert!(fs::read_to_string(profile_path("work").unwrap())
            .unwrap()
            .contains("top-secret-key"));

        save_profile("work", &profile).unwrap();
        assert!(fs::read_to_string(profile_path("work").unwrap())
            .unwrap()
            .contains("top-secret-key"));

        store.fail.set(false);
        migrate_legacy_key(&store, "work", &mut profile).unwrap();
        assert_eq!(
            store.get("work").unwrap().as_deref(),
            Some("top-secret-key")
        );
        assert!(!fs::read_to_string(profile_path("work").unwrap())
            .unwrap()
            .contains("top-secret-key"));
    }

    #[test]
    fn profile_secret_lifecycle_duplicate_rename_delete() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = TempConfigDir::new("lifecycle");
        let store = crate::secrets::MemoryStore::default();
        write_legacy_profile("source", "source-key");
        let mut source = load_profile("source").unwrap();
        migrate_legacy_key(&store, "source", &mut source).unwrap();

        store.set("copy", "stale-key").unwrap();
        duplicate_profile_with_store(&store, "source", "copy").unwrap();
        assert_eq!(store.get("copy").unwrap().as_deref(), Some("source-key"));
        store.set("copy", "copy-key").unwrap();
        assert_eq!(store.get("source").unwrap().as_deref(), Some("source-key"));

        rename_profile_with_store(&store, "copy", "renamed").unwrap();
        assert!(store.get("copy").unwrap().is_none());
        assert_eq!(store.get("renamed").unwrap().as_deref(), Some("copy-key"));
        assert!(!profile_exists("copy"));
        assert!(profile_exists("renamed"));

        delete_profile_with_store(&store, "renamed").unwrap();
        assert!(store.get("renamed").unwrap().is_none());
        assert!(!profile_exists("renamed"));

        create_profile_with_store(&store, "empty", &Profile::default()).unwrap();
        store.set("fresh", "stale-key").unwrap();
        duplicate_profile_with_store(&store, "empty", "fresh").unwrap();
        assert!(store.get("fresh").unwrap().is_none());

        store.set("new-profile", "stale-key").unwrap();
        create_profile_with_store(&store, "new-profile", &Profile::default()).unwrap();
        assert!(store.get("new-profile").unwrap().is_none());
    }

    #[test]
    fn profile_secret_operation_fails_when_keyring_unavailable() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = TempConfigDir::new("unavailable");
        let store = crate::secrets::MemoryStore::default();
        write_legacy_profile("legacy", "legacy-key");
        store.fail.set(true);

        let err = duplicate_profile_with_store(&store, "legacy", "copy").unwrap_err();
        assert!(err.contains("keyring unavailable"));
        assert!(!profile_exists("copy"));
        assert!(fs::read_to_string(profile_path("legacy").unwrap())
            .unwrap()
            .contains("legacy-key"));

        create_profile_with_store(&store, "base", &Profile::default()).unwrap_err();
        assert!(!profile_exists("base"));
    }

    #[test]
    #[ignore = "requires a running desktop keyring"]
    fn real_keyring_migration_roundtrip() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = TempConfigDir::new("real-keyring");
        let name = format!("camerino-selftest-{}", std::process::id());
        let store = secrets::KeyringStore;
        let _ = store.delete(&name);
        write_legacy_profile(&name, "legacy-secret");
        let mut profile = load_profile(&name).unwrap();
        migrate_legacy_key(&store, &name, &mut profile).unwrap();
        assert_eq!(store.get(&name).unwrap().as_deref(), Some("legacy-secret"));
        let text = fs::read_to_string(profile_path(&name).unwrap()).unwrap();
        assert!(!text.contains("legacy-secret"));
        store.delete(&name).unwrap();
        assert!(!store.exists(&name).unwrap());
    }
}
