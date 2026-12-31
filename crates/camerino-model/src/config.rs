use crate::secrets::SecretStore;
use serde::ser::{SerializeStruct, Serializer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::net::IpAddr;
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
    pub always: bool,
    #[serde(default = "default_true")]
    pub headless: bool,
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self {
            always: true,
            headless: true,
        }
    }
}

pub const MIN_PREVIEW_WIDTH: u32 = 160;
pub const MIN_PREVIEW_HEIGHT: u32 = 90;
pub const MAX_PREVIEW_WIDTH: u32 = 1920;
pub const MAX_PREVIEW_HEIGHT: u32 = 1080;
pub const MIN_PREVIEW_FPS: u32 = 1;
pub const MAX_PREVIEW_FPS: u32 = 240;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PreviewConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_preview_max_width")]
    pub max_width: u32,
    #[serde(default = "default_preview_max_height")]
    pub max_height: u32,
    #[serde(default = "default_preview_fps")]
    pub fps: u32,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_width: default_preview_max_width(),
            max_height: default_preview_max_height(),
            fps: default_preview_fps(),
        }
    }
}

impl PreviewConfig {
    pub fn clamped(&self) -> Self {
        Self {
            enabled: self.enabled,
            max_width: self.max_width.clamp(MIN_PREVIEW_WIDTH, MAX_PREVIEW_WIDTH),
            max_height: self
                .max_height
                .clamp(MIN_PREVIEW_HEIGHT, MAX_PREVIEW_HEIGHT),
            fps: self.fps.clamp(MIN_PREVIEW_FPS, MAX_PREVIEW_FPS),
        }
    }
}

fn default_preview_max_width() -> u32 {
    480
}

fn default_preview_max_height() -> u32 {
    300
}

fn default_preview_fps() -> u32 {
    30
}

pub const MIN_SNAP_DISTANCE: u32 = 1;
pub const MAX_SNAP_DISTANCE: u32 = 32;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SnappingConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub snap_to_canvas: bool,
    #[serde(default = "default_true")]
    pub snap_to_placements: bool,
    #[serde(default = "default_snap_distance")]
    pub distance_px: u32,
}

impl Default for SnappingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            snap_to_canvas: true,
            snap_to_placements: true,
            distance_px: default_snap_distance(),
        }
    }
}

impl SnappingConfig {
    pub fn clamped(&self) -> Self {
        Self {
            enabled: self.enabled,
            snap_to_canvas: self.snap_to_canvas,
            snap_to_placements: self.snap_to_placements,
            distance_px: self.distance_px.clamp(MIN_SNAP_DISTANCE, MAX_SNAP_DISTANCE),
        }
    }
}

fn default_snap_distance() -> u32 {
    8
}

pub const MIN_WEB_PORT: u32 = 1;
pub const MAX_WEB_PORT: u32 = 65535;
pub const MIN_WEB_PREVIEW_WIDTH: u32 = 160;
pub const MIN_WEB_PREVIEW_HEIGHT: u32 = 90;
pub const MAX_WEB_PREVIEW_WIDTH: u32 = 3840;
pub const MAX_WEB_PREVIEW_HEIGHT: u32 = 2160;
pub const MIN_WEB_PREVIEW_FPS: u32 = 1;
pub const MAX_WEB_PREVIEW_FPS: u32 = 60;
pub const MIN_WEB_PREVIEW_QUALITY: u32 = 1;
pub const MAX_WEB_PREVIEW_QUALITY: u32 = 100;
pub const MIN_WEB_VIEWERS: u32 = 1;
pub const MAX_WEB_VIEWERS: u32 = 16;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WebConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_web_bind")]
    pub bind: String,
    #[serde(default = "default_web_port")]
    pub port: u32,
    #[serde(default = "default_true")]
    pub preview_enabled: bool,
    #[serde(default = "default_web_preview_fps")]
    pub preview_fps: u32,
    #[serde(default = "default_web_preview_max_width")]
    pub preview_max_width: u32,
    #[serde(default = "default_web_preview_max_height")]
    pub preview_max_height: u32,
    #[serde(default = "default_web_preview_quality")]
    pub preview_quality: u32,
    #[serde(default = "default_web_max_viewers")]
    pub max_viewers: u32,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind: default_web_bind(),
            port: default_web_port(),
            preview_enabled: true,
            preview_fps: default_web_preview_fps(),
            preview_max_width: default_web_preview_max_width(),
            preview_max_height: default_web_preview_max_height(),
            preview_quality: default_web_preview_quality(),
            max_viewers: default_web_max_viewers(),
        }
    }
}

impl WebConfig {
    pub fn clamped(&self) -> Self {
        let bind = self
            .bind
            .trim()
            .parse::<IpAddr>()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|_| default_web_bind());
        Self {
            enabled: self.enabled,
            bind,
            port: self.port.clamp(MIN_WEB_PORT, MAX_WEB_PORT),
            preview_enabled: self.preview_enabled,
            preview_fps: self
                .preview_fps
                .clamp(MIN_WEB_PREVIEW_FPS, MAX_WEB_PREVIEW_FPS),
            preview_max_width: self
                .preview_max_width
                .clamp(MIN_WEB_PREVIEW_WIDTH, MAX_WEB_PREVIEW_WIDTH),
            preview_max_height: self
                .preview_max_height
                .clamp(MIN_WEB_PREVIEW_HEIGHT, MAX_WEB_PREVIEW_HEIGHT),
            preview_quality: self
                .preview_quality
                .clamp(MIN_WEB_PREVIEW_QUALITY, MAX_WEB_PREVIEW_QUALITY),
            max_viewers: self.max_viewers.clamp(MIN_WEB_VIEWERS, MAX_WEB_VIEWERS),
        }
    }

    pub fn bind_ip(&self) -> IpAddr {
        self.clamped()
            .bind
            .parse()
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
    }

    pub fn is_loopback(&self) -> bool {
        self.bind_ip().is_loopback()
    }
}

fn default_web_bind() -> String {
    "127.0.0.1".to_string()
}

fn default_web_port() -> u32 {
    8765
}

fn default_web_preview_fps() -> u32 {
    15
}

fn default_web_preview_max_width() -> u32 {
    1280
}

fn default_web_preview_max_height() -> u32 {
    720
}

fn default_web_preview_quality() -> u32 {
    80
}

fn default_web_max_viewers() -> u32 {
    4
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GlobalConfig {
    #[serde(default = "default_profile_name")]
    pub active_profile: String,
    #[serde(default)]
    pub on_window_close: WindowClose,
    #[serde(default = "default_true")]
    pub confirm_stream_start: bool,
    #[serde(default = "default_true")]
    pub confirm_stream_stop: bool,
    #[serde(default)]
    pub preview: PreviewConfig,
    #[serde(default)]
    pub web: WebConfig,
    #[serde(default)]
    pub tray: TrayConfig,
    #[serde(default)]
    pub snapping: SnappingConfig,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            active_profile: default_profile_name(),
            on_window_close: WindowClose::Background,
            confirm_stream_start: true,
            confirm_stream_stop: true,
            preview: PreviewConfig::default(),
            web: WebConfig::default(),
            tray: TrayConfig::default(),
            snapping: SnappingConfig::default(),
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

pub const MIN_CANVAS_WIDTH: u32 = 160;
pub const MIN_CANVAS_HEIGHT: u32 = 90;
pub const MAX_CANVAS_WIDTH: u32 = 7680;
pub const MAX_CANVAS_HEIGHT: u32 = 4320;
pub const MIN_CANVAS_FPS: u32 = 1;
pub const MAX_CANVAS_FPS: u32 = 240;

fn round_up_to_four(value: u32) -> u32 {
    let remainder = value % 4;
    if remainder == 0 {
        value
    } else {
        value + (4 - remainder)
    }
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

impl CanvasConfig {
    /// Normalizes the Canvas to encoder-compatible limits: Width 160–7680 and
    /// Height 90–4320 (both rounded up to a multiple of 4, so the effective
    /// minimum Height is 92), and FPS 1–240.
    pub fn normalized(&self) -> Self {
        Self {
            width: round_up_to_four(self.width.clamp(MIN_CANVAS_WIDTH, MAX_CANVAS_WIDTH))
                .min(MAX_CANVAS_WIDTH),
            height: round_up_to_four(self.height.clamp(MIN_CANVAS_HEIGHT, MAX_CANVAS_HEIGHT))
                .min(MAX_CANVAS_HEIGHT),
            fps: self.fps.clamp(MIN_CANVAS_FPS, MAX_CANVAS_FPS),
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

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CameraFormat {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum BackgroundRemovalModel {
    #[default]
    #[serde(rename = "mediapipe")]
    MediaPipe,
    #[serde(rename = "modnet")]
    ModNet,
}

impl BackgroundRemovalModel {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BackgroundRemovalConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "BackgroundRemovalModel::is_default")]
    pub model: BackgroundRemovalModel,
    #[serde(default = "default_background_feather")]
    pub feather: f32,
    #[serde(default = "default_background_smoothing")]
    pub smoothing: f32,
}

impl Default for BackgroundRemovalConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: BackgroundRemovalModel::default(),
            feather: default_background_feather(),
            smoothing: default_background_smoothing(),
        }
    }
}

impl BackgroundRemovalConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn sanitized(&self) -> Self {
        Self {
            enabled: self.enabled,
            model: self.model,
            feather: clamp_filter_value(self.feather, 0.0, 100.0, 20.0),
            smoothing: clamp_filter_value(self.smoothing, 0.0, 100.0, 50.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BrowserMode {
    #[default]
    Url,
    File,
    Html,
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
        mode: BrowserMode,
        #[serde(default)]
        url: String,
        #[serde(default)]
        path: String,
        #[serde(default)]
        html: String,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<CameraFormat>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        controls: BTreeMap<String, i64>,
        #[serde(default, skip_serializing_if = "BackgroundRemovalConfig::is_default")]
        background_removal: BackgroundRemovalConfig,
    },
    AudioInput {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
    },
    AudioOutput {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
    },
}

impl SourceKind {
    pub fn is_audio(&self) -> bool {
        matches!(self, Self::AudioInput { .. } | Self::AudioOutput { .. })
    }

    /// Sources with a live runtime that can be shut down while hidden and
    /// recreated when shown again.
    pub fn supports_shutdown_when_not_visible(&self) -> bool {
        matches!(
            self,
            Self::Media { .. }
                | Self::Browser { .. }
                | Self::Camera { .. }
                | Self::Monitor { .. }
                | Self::Window { .. }
        )
    }
}

fn is_false(value: &bool) -> bool {
    !*value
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
    #[serde(default, skip_serializing_if = "is_false")]
    pub shutdown_when_not_visible: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub wait_until_loaded: bool,
    #[serde(flatten)]
    pub kind: SourceKind,
}

impl SourceConfig {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: SourceKind) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            shutdown_when_not_visible: false,
            wait_until_loaded: false,
            kind,
        }
    }

    pub fn shuts_down_when_not_visible(&self) -> bool {
        self.shutdown_when_not_visible && self.kind.supports_shutdown_when_not_visible()
    }

    pub fn waits_until_loaded(&self) -> bool {
        self.wait_until_loaded && self.shuts_down_when_not_visible()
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

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StrokeAlign {
    #[default]
    Inside,
    Center,
    Outside,
}

impl StrokeAlign {
    pub fn options() -> &'static [StrokeAlign] {
        &[Self::Inside, Self::Center, Self::Outside]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Inside => "Inside",
            Self::Center => "Center",
            Self::Outside => "Outside",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShadowKind {
    #[default]
    Outer,
    Inner,
}

impl ShadowKind {
    pub fn options() -> &'static [ShadowKind] {
        &[Self::Outer, Self::Inner]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Outer => "Outer",
            Self::Inner => "Inner",
        }
    }
}

fn default_placement_color() -> String {
    "#000000".to_string()
}

fn default_stroke_width() -> f32 {
    4.0
}

fn default_shadow_color() -> String {
    "#00000080".to_string()
}

fn default_shadow_offset_y() -> f32 {
    4.0
}

fn default_shadow_blur() -> f32 {
    12.0
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ShadowConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub kind: ShadowKind,
    #[serde(default = "default_shadow_color")]
    pub color: String,
    #[serde(default)]
    pub offset_x: f32,
    #[serde(default = "default_shadow_offset_y")]
    pub offset_y: f32,
    #[serde(default = "default_shadow_blur")]
    pub blur: f32,
    #[serde(default)]
    pub spread: f32,
}

impl Default for ShadowConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            kind: ShadowKind::Outer,
            color: default_shadow_color(),
            offset_x: 0.0,
            offset_y: default_shadow_offset_y(),
            blur: default_shadow_blur(),
            spread: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SourcePlacement {
    pub source_id: String,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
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
    #[serde(default)]
    pub flip_horizontal: bool,
    #[serde(default)]
    pub flip_vertical: bool,
    #[serde(default)]
    pub rotation: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub scale_filter: ScaleFilter,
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
    #[serde(default)]
    pub fill_enabled: bool,
    #[serde(default = "default_placement_color")]
    pub fill_color: String,
    #[serde(default)]
    pub stroke_enabled: bool,
    #[serde(default = "default_placement_color")]
    pub stroke_color: String,
    #[serde(default = "default_stroke_width")]
    pub stroke_width: f32,
    #[serde(default)]
    pub stroke_align: StrokeAlign,
    #[serde(default)]
    pub corner_radius: f32,
    #[serde(default)]
    pub drop_shadow_enabled: bool,
    #[serde(default = "default_shadow_color")]
    pub drop_shadow_color: String,
    #[serde(default)]
    pub drop_shadow_offset_x: f32,
    #[serde(default = "default_shadow_offset_y")]
    pub drop_shadow_offset_y: f32,
    #[serde(default = "default_shadow_blur")]
    pub drop_shadow_blur: f32,
    #[serde(default)]
    pub shadows: Vec<ShadowConfig>,
    #[serde(default)]
    pub filters: Vec<VideoFilterConfig>,
    #[serde(default)]
    pub backdrop_filters: Vec<BackdropFilterConfig>,
}

impl SourcePlacement {
    pub fn new(
        source_id: impl Into<String>,
        kind: &SourceKind,
        canvas_w: u32,
        canvas_h: u32,
    ) -> Self {
        let audio = kind.is_audio();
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
            SourceKind::AudioInput { .. } | SourceKind::AudioOutput { .. } => (0.0, 0.0),
        };
        Self {
            source_id: source_id.into(),
            visible: true,
            locked: false,
            x: if audio {
                0.0
            } else {
                ((canvas_w as f32 - w) / 2.0).max(0.0)
            },
            y: if audio {
                0.0
            } else {
                ((canvas_h as f32 - h) / 2.0).max(0.0)
            },
            w,
            h,
            crop_left: 0.0,
            crop_top: 0.0,
            crop_right: 0.0,
            crop_bottom: 0.0,
            flip_horizontal: false,
            flip_vertical: false,
            rotation: 0.0,
            opacity: 1.0,
            scale_filter: ScaleFilter::Bilinear,
            bounds_mode: BoundsMode::Auto,
            bounds_align_x: HorizontalAlign::Center,
            bounds_align_y: VerticalAlign::Center,
            bounds_w: 0.0,
            bounds_h: 0.0,
            crop_to_bounds: false,
            fill_enabled: false,
            fill_color: default_placement_color(),
            stroke_enabled: false,
            stroke_color: default_placement_color(),
            stroke_width: default_stroke_width(),
            stroke_align: StrokeAlign::Inside,
            corner_radius: 0.0,
            drop_shadow_enabled: false,
            drop_shadow_color: default_shadow_color(),
            drop_shadow_offset_x: 0.0,
            drop_shadow_offset_y: default_shadow_offset_y(),
            drop_shadow_blur: default_shadow_blur(),
            shadows: Vec::new(),
            filters: Vec::new(),
            backdrop_filters: Vec::new(),
        }
    }

    /// Toggles horizontal content mirroring without changing crop, Bounds or
    /// alignment; only the content inside the visible region is mirrored.
    pub fn toggle_flip_horizontal(&mut self) {
        self.flip_horizontal = !self.flip_horizontal;
    }

    /// Toggles vertical content mirroring without changing crop, Bounds or
    /// alignment; only the content inside the visible region is mirrored.
    pub fn toggle_flip_vertical(&mut self) {
        self.flip_vertical = !self.flip_vertical;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VideoFilterConfig {
    ColorCorrection {
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default)]
        brightness: f32,
        #[serde(default)]
        contrast: f32,
        #[serde(default = "default_video_saturation")]
        saturation: f32,
        #[serde(default)]
        hue: f32,
        #[serde(default = "default_video_gamma")]
        gamma: f32,
    },
    ChromaKey {
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_chroma_key_color")]
        color: String,
        #[serde(default = "default_chroma_similarity")]
        similarity: f32,
        #[serde(default = "default_chroma_smoothness")]
        smoothness: f32,
        #[serde(default)]
        spill: f32,
    },
    Blur {
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_video_blur_radius")]
        radius: f32,
    },
}

/// Filters applied to the already-composed Canvas behind a Source Placement
/// within its Placement Frame, before Fill and content are painted.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BackdropFilterConfig {
    ColorCorrection {
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default)]
        brightness: f32,
        #[serde(default)]
        contrast: f32,
        #[serde(default = "default_video_saturation")]
        saturation: f32,
        #[serde(default)]
        hue: f32,
        #[serde(default = "default_video_gamma")]
        gamma: f32,
    },
    Blur {
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_video_blur_radius")]
        radius: f32,
    },
}

fn default_video_saturation() -> f32 {
    100.0
}
fn default_video_gamma() -> f32 {
    1.0
}
fn default_chroma_key_color() -> String {
    "#00ff00".to_string()
}
fn default_chroma_similarity() -> f32 {
    40.0
}
fn default_chroma_smoothness() -> f32 {
    10.0
}
fn default_video_blur_radius() -> f32 {
    10.0
}
fn default_background_feather() -> f32 {
    20.0
}
fn default_background_smoothing() -> f32 {
    50.0
}

fn clamp_filter_value(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

fn normalize_rgb_hex(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{}", digits.to_ascii_lowercase())
    } else {
        fallback.to_string()
    }
}

impl VideoFilterConfig {
    pub fn kind_name(&self) -> &'static str {
        match self {
            VideoFilterConfig::ColorCorrection { .. } => "Color Correction",
            VideoFilterConfig::ChromaKey { .. } => "Chroma Key",
            VideoFilterConfig::Blur { .. } => "Blur",
        }
    }

    pub fn new_color_correction() -> Self {
        Self::ColorCorrection {
            enabled: true,
            brightness: 0.0,
            contrast: 0.0,
            saturation: default_video_saturation(),
            hue: 0.0,
            gamma: default_video_gamma(),
        }
    }

    pub fn new_chroma_key() -> Self {
        Self::ChromaKey {
            enabled: true,
            color: default_chroma_key_color(),
            similarity: default_chroma_similarity(),
            smoothness: default_chroma_smoothness(),
            spill: 0.0,
        }
    }

    pub fn new_blur() -> Self {
        Self::Blur {
            enabled: true,
            radius: default_video_blur_radius(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        match self {
            VideoFilterConfig::ColorCorrection { enabled, .. }
            | VideoFilterConfig::ChromaKey { enabled, .. }
            | VideoFilterConfig::Blur { enabled, .. } => *enabled,
        }
    }

    pub fn set_enabled(&mut self, active: bool) {
        match self {
            VideoFilterConfig::ColorCorrection { enabled, .. }
            | VideoFilterConfig::ChromaKey { enabled, .. }
            | VideoFilterConfig::Blur { enabled, .. } => *enabled = active,
        }
    }

    pub fn sanitized(&self) -> Self {
        match self {
            VideoFilterConfig::ColorCorrection {
                enabled,
                brightness,
                contrast,
                saturation,
                hue,
                gamma,
            } => VideoFilterConfig::ColorCorrection {
                enabled: *enabled,
                brightness: clamp_filter_value(*brightness, -100.0, 100.0, 0.0),
                contrast: clamp_filter_value(*contrast, -100.0, 100.0, 0.0),
                saturation: clamp_filter_value(*saturation, 0.0, 200.0, 100.0),
                hue: clamp_filter_value(*hue, -180.0, 180.0, 0.0),
                gamma: clamp_filter_value(*gamma, 0.1, 3.0, 1.0),
            },
            VideoFilterConfig::ChromaKey {
                enabled,
                color,
                similarity,
                smoothness,
                spill,
            } => VideoFilterConfig::ChromaKey {
                enabled: *enabled,
                color: normalize_rgb_hex(color, &default_chroma_key_color()),
                similarity: clamp_filter_value(*similarity, 0.0, 100.0, 40.0),
                smoothness: clamp_filter_value(*smoothness, 0.0, 100.0, 10.0),
                spill: clamp_filter_value(*spill, 0.0, 100.0, 0.0),
            },
            VideoFilterConfig::Blur { enabled, radius } => VideoFilterConfig::Blur {
                enabled: *enabled,
                radius: clamp_filter_value(*radius, 0.0, 200.0, 10.0),
            },
        }
    }
}

impl BackdropFilterConfig {
    pub fn kind_name(&self) -> &'static str {
        match self {
            BackdropFilterConfig::ColorCorrection { .. } => "Color Correction",
            BackdropFilterConfig::Blur { .. } => "Blur",
        }
    }

    pub fn new_color_correction() -> Self {
        Self::ColorCorrection {
            enabled: true,
            brightness: 0.0,
            contrast: 0.0,
            saturation: default_video_saturation(),
            hue: 0.0,
            gamma: default_video_gamma(),
        }
    }

    pub fn new_blur() -> Self {
        Self::Blur {
            enabled: true,
            radius: default_video_blur_radius(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        match self {
            BackdropFilterConfig::ColorCorrection { enabled, .. }
            | BackdropFilterConfig::Blur { enabled, .. } => *enabled,
        }
    }

    pub fn set_enabled(&mut self, active: bool) {
        match self {
            BackdropFilterConfig::ColorCorrection { enabled, .. }
            | BackdropFilterConfig::Blur { enabled, .. } => *enabled = active,
        }
    }

    pub fn sanitized(&self) -> Self {
        match self {
            BackdropFilterConfig::ColorCorrection {
                enabled,
                brightness,
                contrast,
                saturation,
                hue,
                gamma,
            } => BackdropFilterConfig::ColorCorrection {
                enabled: *enabled,
                brightness: clamp_filter_value(*brightness, -100.0, 100.0, 0.0),
                contrast: clamp_filter_value(*contrast, -100.0, 100.0, 0.0),
                saturation: clamp_filter_value(*saturation, 0.0, 200.0, 100.0),
                hue: clamp_filter_value(*hue, -180.0, 180.0, 0.0),
                gamma: clamp_filter_value(*gamma, 0.1, 3.0, 1.0),
            },
            BackdropFilterConfig::Blur { enabled, radius } => BackdropFilterConfig::Blur {
                enabled: *enabled,
                radius: clamp_filter_value(*radius, 0.0, 200.0, 10.0),
            },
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

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioChannelKind {
    /// Legacy profile channel; migrated into an `AudioOutput` Source on load.
    System,
    /// Legacy profile channel; migrated into an `AudioInput` Source on load.
    Microphone,
    Media,
    Browser,
    AudioInput,
    AudioOutput,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderCodec {
    H264Nvenc,
    HevcNvenc,
    LibX264,
}

impl EncoderCodec {
    pub fn from_id(codec: &str) -> Self {
        match codec {
            "hevc_nvenc" => Self::HevcNvenc,
            "libx264" => Self::LibX264,
            _ => Self::H264Nvenc,
        }
    }

    pub fn is_nvenc(self) -> bool {
        matches!(self, Self::H264Nvenc | Self::HevcNvenc)
    }

    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::H264Nvenc => "h264_nvenc",
            Self::HevcNvenc => "hevc_nvenc",
            Self::LibX264 => "libx264",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderOutput {
    Recording,
    Streaming,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EncoderPreset {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    P7,
    Ultrafast,
    Superfast,
    Veryfast,
    Faster,
    Fast,
    Medium,
    Slow,
    Slower,
    Veryslow,
    Placebo,
}

const NVENC_PRESETS: &[EncoderPreset] = &[
    EncoderPreset::P1,
    EncoderPreset::P2,
    EncoderPreset::P3,
    EncoderPreset::P4,
    EncoderPreset::P5,
    EncoderPreset::P6,
    EncoderPreset::P7,
];
const X264_PRESETS: &[EncoderPreset] = &[
    EncoderPreset::Ultrafast,
    EncoderPreset::Superfast,
    EncoderPreset::Veryfast,
    EncoderPreset::Faster,
    EncoderPreset::Fast,
    EncoderPreset::Medium,
    EncoderPreset::Slow,
    EncoderPreset::Slower,
    EncoderPreset::Veryslow,
    EncoderPreset::Placebo,
];

impl EncoderPreset {
    pub fn options(codec: EncoderCodec) -> &'static [EncoderPreset] {
        if codec == EncoderCodec::LibX264 {
            X264_PRESETS
        } else {
            NVENC_PRESETS
        }
    }

    pub fn applies_to(self, codec: EncoderCodec) -> bool {
        Self::options(codec).contains(&self)
    }

    pub fn arg(self) -> &'static str {
        match self {
            Self::P1 => "p1",
            Self::P2 => "p2",
            Self::P3 => "p3",
            Self::P4 => "p4",
            Self::P5 => "p5",
            Self::P6 => "p6",
            Self::P7 => "p7",
            Self::Ultrafast => "ultrafast",
            Self::Superfast => "superfast",
            Self::Veryfast => "veryfast",
            Self::Faster => "faster",
            Self::Fast => "fast",
            Self::Medium => "medium",
            Self::Slow => "slow",
            Self::Slower => "slower",
            Self::Veryslow => "veryslow",
            Self::Placebo => "placebo",
        }
    }

    pub fn label(self) -> &'static str {
        self.arg()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EncoderTune {
    None,
    Hq,
    Uhq,
    Ll,
    Ull,
    Lossless,
    Film,
    Animation,
    Grain,
    Stillimage,
    Psnr,
    Ssim,
    Fastdecode,
    Zerolatency,
}

const H264_NVENC_TUNES: &[EncoderTune] = &[
    EncoderTune::None,
    EncoderTune::Hq,
    EncoderTune::Ll,
    EncoderTune::Ull,
    EncoderTune::Lossless,
];
const HEVC_NVENC_TUNES: &[EncoderTune] = &[
    EncoderTune::None,
    EncoderTune::Hq,
    EncoderTune::Uhq,
    EncoderTune::Ll,
    EncoderTune::Ull,
    EncoderTune::Lossless,
];
const X264_TUNES: &[EncoderTune] = &[
    EncoderTune::None,
    EncoderTune::Film,
    EncoderTune::Animation,
    EncoderTune::Grain,
    EncoderTune::Stillimage,
    EncoderTune::Psnr,
    EncoderTune::Ssim,
    EncoderTune::Fastdecode,
    EncoderTune::Zerolatency,
];

impl EncoderTune {
    pub fn options(codec: EncoderCodec) -> &'static [EncoderTune] {
        match codec {
            EncoderCodec::H264Nvenc => H264_NVENC_TUNES,
            EncoderCodec::HevcNvenc => HEVC_NVENC_TUNES,
            EncoderCodec::LibX264 => X264_TUNES,
        }
    }

    pub fn applies_to(self, codec: EncoderCodec) -> bool {
        Self::options(codec).contains(&self)
    }

    pub fn arg(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Hq => Some("hq"),
            Self::Uhq => Some("uhq"),
            Self::Ll => Some("ll"),
            Self::Ull => Some("ull"),
            Self::Lossless => Some("lossless"),
            Self::Film => Some("film"),
            Self::Animation => Some("animation"),
            Self::Grain => Some("grain"),
            Self::Stillimage => Some("stillimage"),
            Self::Psnr => Some("psnr"),
            Self::Ssim => Some("ssim"),
            Self::Fastdecode => Some("fastdecode"),
            Self::Zerolatency => Some("zerolatency"),
        }
    }

    pub fn label(self) -> &'static str {
        self.arg().unwrap_or("None")
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EncoderProfile {
    Auto,
    Baseline,
    Main,
    High,
}

const H264_PROFILES: &[EncoderProfile] = &[
    EncoderProfile::Auto,
    EncoderProfile::Baseline,
    EncoderProfile::Main,
    EncoderProfile::High,
];
const HEVC_PROFILES: &[EncoderProfile] = &[EncoderProfile::Auto, EncoderProfile::Main];

impl EncoderProfile {
    pub fn options(codec: EncoderCodec) -> &'static [EncoderProfile] {
        if codec == EncoderCodec::HevcNvenc {
            HEVC_PROFILES
        } else {
            H264_PROFILES
        }
    }

    pub fn applies_to(self, codec: EncoderCodec) -> bool {
        Self::options(codec).contains(&self)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Baseline => "Baseline",
            Self::Main => "Main",
            Self::High => "High",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EncoderMultipass {
    Disabled,
    Qres,
    Fullres,
}

impl EncoderMultipass {
    pub fn options(codec: EncoderCodec) -> &'static [EncoderMultipass] {
        if codec.is_nvenc() {
            &[Self::Disabled, Self::Qres, Self::Fullres]
        } else {
            &[Self::Disabled]
        }
    }

    pub fn applies_to(self, codec: EncoderCodec) -> bool {
        codec.is_nvenc()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Qres => "QRes",
            Self::Fullres => "Full-res",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EncoderAq {
    Off,
    Spatial,
    Temporal,
    SpatialTemporal,
    Fast,
    AutoVariance,
    DarkBias,
}

impl EncoderAq {
    pub fn options(codec: EncoderCodec) -> &'static [EncoderAq] {
        if codec.is_nvenc() {
            &[
                Self::Off,
                Self::Spatial,
                Self::Temporal,
                Self::SpatialTemporal,
            ]
        } else {
            &[Self::Off, Self::Fast, Self::AutoVariance, Self::DarkBias]
        }
    }

    pub fn applies_to(self, codec: EncoderCodec) -> bool {
        Self::options(codec).contains(&self)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Spatial => "Spatial",
            Self::Temporal => "Temporal",
            Self::SpatialTemporal => "Spatial + Temporal",
            Self::Fast => "Fast",
            Self::AutoVariance => "Auto-variance",
            Self::DarkBias => "Dark bias",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    #[default]
    Bt709,
    Bt601,
}

impl ColorSpace {
    pub fn options() -> &'static [ColorSpace] {
        &[Self::Bt709, Self::Bt601]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bt709 => "BT.709",
            Self::Bt601 => "BT.601",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ColorRange {
    #[default]
    Limited,
    Full,
}

impl ColorRange {
    pub fn options() -> &'static [ColorRange] {
        &[Self::Limited, Self::Full]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Limited => "Limited (TV)",
            Self::Full => "Full (PC)",
        }
    }
}

/// Output dimensions and color conversion parameters for GPU YUV readback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct YuvConversionSpec {
    pub width: u32,
    pub height: u32,
    pub color_space: ColorSpace,
    pub color_range: ColorRange,
}

#[derive(Clone, Copy, Debug, Default, Hash, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScaleFilter {
    Nearest,
    Area,
    #[default]
    Bilinear,
    Bicubic,
}

impl ScaleFilter {
    pub fn options() -> &'static [ScaleFilter] {
        &[Self::Nearest, Self::Area, Self::Bilinear, Self::Bicubic]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Nearest => "Nearest",
            Self::Area => "Area",
            Self::Bilinear => "Bilinear",
            Self::Bicubic => "Bicubic",
        }
    }
}

pub fn max_b_frames(codec: EncoderCodec) -> u32 {
    match codec {
        EncoderCodec::LibX264 => 16,
        EncoderCodec::H264Nvenc => 4,
        // HEVC NVENC on this machine's GPU rejects B-frames.
        EncoderCodec::HevcNvenc => 0,
    }
}

pub fn default_b_frames(codec: EncoderCodec) -> u32 {
    match codec {
        EncoderCodec::HevcNvenc => 0,
        EncoderCodec::H264Nvenc | EncoderCodec::LibX264 => 3,
    }
}

pub fn lookahead_bounds(codec: EncoderCodec) -> (i32, i32) {
    if codec == EncoderCodec::LibX264 {
        (-1, 250)
    } else {
        (0, 32)
    }
}

pub fn default_lookahead(codec: EncoderCodec) -> i32 {
    if codec == EncoderCodec::LibX264 {
        -1
    } else {
        0
    }
}

pub const MAX_X264_THREADS: u32 = 64;

/// Default x264 thread count when `x264_threads` is unset or zero: reserve
/// roughly half the logical CPUs for the UI/render loop.
pub fn default_x264_threads() -> u32 {
    let logical = std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1);
    ((logical / 2).max(1)) as u32
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncoderConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<EncoderPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tune: Option<EncoderTune>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder_profile: Option<EncoderProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b_frames: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multipass: Option<EncoderMultipass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookahead: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aq: Option<EncoderAq>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x264_threads: Option<u32>,
    /// Legacy per-Output color keys, read only to migrate older Profiles into
    /// the shared Profile-level `color_space`/`color_range`. Never serialized.
    #[serde(default, skip_serializing)]
    pub color_space: Option<ColorSpace>,
    /// Legacy per-Output color keys, read only to migrate older Profiles into
    /// the shared Profile-level `color_space`/`color_range`. Never serialized.
    #[serde(default, skip_serializing)]
    pub color_range: Option<ColorRange>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedEncoderConfig {
    pub preset: EncoderPreset,
    pub tune: EncoderTune,
    pub encoder_profile: EncoderProfile,
    pub b_frames: u32,
    pub multipass: EncoderMultipass,
    pub lookahead: i32,
    pub aq: EncoderAq,
    pub x264_threads: u32,
}

impl EncoderConfig {
    pub fn resolved(&self, codec: EncoderCodec, output: EncoderOutput) -> ResolvedEncoderConfig {
        let default_preset = match (codec, output) {
            (EncoderCodec::LibX264, EncoderOutput::Recording) => EncoderPreset::Medium,
            (EncoderCodec::LibX264, EncoderOutput::Streaming) => EncoderPreset::Veryfast,
            _ => EncoderPreset::P4,
        };
        let preset = self
            .preset
            .filter(|preset| preset.applies_to(codec))
            .unwrap_or(default_preset);
        let default_tune = match (codec, output) {
            (EncoderCodec::LibX264, EncoderOutput::Streaming) => EncoderTune::Zerolatency,
            (EncoderCodec::LibX264, EncoderOutput::Recording) => EncoderTune::None,
            _ => EncoderTune::Hq,
        };
        let tune = self
            .tune
            .filter(|tune| tune.applies_to(codec))
            .unwrap_or(default_tune);
        let encoder_profile = self
            .encoder_profile
            .filter(|profile| profile.applies_to(codec))
            .unwrap_or(EncoderProfile::Auto);
        let b_frames = match self.b_frames {
            Some(value) if value <= max_b_frames(codec) => value,
            _ => default_b_frames(codec),
        };
        let multipass = self
            .multipass
            .filter(|multipass| multipass.applies_to(codec))
            .unwrap_or(EncoderMultipass::Disabled);
        let (la_min, la_max) = lookahead_bounds(codec);
        let lookahead = match self.lookahead {
            Some(value) if (la_min..=la_max).contains(&value) => value,
            _ => default_lookahead(codec),
        };
        let aq = self.aq.filter(|aq| aq.applies_to(codec)).unwrap_or(
            if codec == EncoderCodec::LibX264 {
                EncoderAq::Fast
            } else {
                EncoderAq::Off
            },
        );
        let x264_threads = match self.x264_threads {
            Some(value) if (1..=MAX_X264_THREADS).contains(&value) => value,
            _ => default_x264_threads(),
        };
        ResolvedEncoderConfig {
            preset,
            tune,
            encoder_profile,
            b_frames,
            multipass,
            lookahead,
            aq,
            x264_threads,
        }
    }

    pub fn validate(&self, codec: EncoderCodec) -> Result<(), String> {
        if let Some(value) = self.b_frames {
            let max = max_b_frames(codec);
            if value > max {
                return Err(format!(
                    "b_frames must be between 0 and {max} for {}",
                    codec.ffmpeg_name()
                ));
            }
        }
        if let Some(value) = self.lookahead {
            let (min, max) = lookahead_bounds(codec);
            if value < min || value > max {
                return Err(format!(
                    "lookahead must be between {min} and {max} for {}",
                    codec.ffmpeg_name()
                ));
            }
        }
        if codec == EncoderCodec::LibX264 {
            if let Some(value) = self.x264_threads {
                if value > MAX_X264_THREADS {
                    return Err(format!(
                        "x264_threads must be between 0 and {MAX_X264_THREADS} for {}",
                        codec.ffmpeg_name()
                    ));
                }
            }
        }
        Ok(())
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
    #[serde(default = "default_record_audio_kbps")]
    pub audio_bitrate_kbps: u32,
    #[serde(default)]
    pub separate_audio_tracks: bool,
    #[serde(default = "default_true")]
    pub use_stream_encoder: bool,
    #[serde(default)]
    pub split_on_stream_bitrate_change: bool,
    #[serde(default)]
    pub record_while_streaming: bool,
    #[serde(default)]
    pub keep_recording_after_stream: bool,
    #[serde(flatten)]
    pub encoder: EncoderConfig,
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
            audio_bitrate_kbps: default_record_audio_kbps(),
            separate_audio_tracks: false,
            use_stream_encoder: true,
            split_on_stream_bitrate_change: false,
            record_while_streaming: false,
            keep_recording_after_stream: false,
            encoder: EncoderConfig::default(),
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
    #[serde(default = "default_stream_kbps")]
    pub bitrate_kbps: u32,
    #[serde(default = "default_keyframe_seconds")]
    pub keyframe_seconds: u32,
    #[serde(default = "default_stream_audio_kbps")]
    pub audio_bitrate_kbps: u32,
    #[serde(default = "default_true")]
    pub adaptive_bitrate: bool,
    #[serde(flatten)]
    pub encoder: EncoderConfig,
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
            bitrate_kbps: default_stream_kbps(),
            keyframe_seconds: default_keyframe_seconds(),
            audio_bitrate_kbps: default_stream_audio_kbps(),
            adaptive_bitrate: true,
            encoder: EncoderConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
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
    #[serde(default)]
    pub color_space: ColorSpace,
    #[serde(default)]
    pub color_range: ColorRange,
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
            color_space: ColorSpace::Bt709,
            color_range: ColorRange::Limited,
            transitions: TransitionsConfig::default(),
            recording: RecordingConfig::default(),
            stream: StreamConfig::default(),
        }
    }
}

fn solid_color_source_ids(sources: &[SourceConfig]) -> HashSet<String> {
    sources
        .iter()
        .filter(|source| matches!(source.kind, SourceKind::SolidColor { .. }))
        .map(|source| source.id.clone())
        .collect()
}

impl Serialize for Profile {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let solid_sources = solid_color_source_ids(&self.sources);
        let scenes: Vec<SceneSer<'_>> = self
            .scenes
            .iter()
            .map(|scene| SceneSer {
                id: &scene.id,
                name: &scene.name,
                placements: scene
                    .placements
                    .iter()
                    .map(|placement| PlacementSer {
                        placement,
                        include_fill: !solid_sources.contains(&placement.source_id),
                    })
                    .collect(),
            })
            .collect();
        ProfileSer {
            sources: &self.sources,
            canvas: &self.canvas,
            studio_mode: self.studio_mode,
            scenes,
            audio_channels: &self.audio_channels,
            color_space: self.color_space,
            color_range: self.color_range,
            transitions: &self.transitions,
            recording: &self.recording,
            stream: &self.stream,
        }
        .serialize(serializer)
    }
}

#[derive(Serialize)]
struct ProfileSer<'a> {
    sources: &'a [SourceConfig],
    canvas: &'a CanvasConfig,
    studio_mode: bool,
    scenes: Vec<SceneSer<'a>>,
    audio_channels: &'a [AudioChannelConfig],
    color_space: ColorSpace,
    color_range: ColorRange,
    transitions: &'a TransitionsConfig,
    recording: &'a RecordingConfig,
    stream: &'a StreamConfig,
}

#[derive(Serialize)]
struct SceneSer<'a> {
    id: &'a str,
    name: &'a str,
    placements: Vec<PlacementSer<'a>>,
}

struct PlacementSer<'a> {
    placement: &'a SourcePlacement,
    include_fill: bool,
}

impl Serialize for PlacementSer<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let placement = self.placement;
        let field_count = if self.include_fill { 36 } else { 34 };
        let mut state = serializer.serialize_struct("SourcePlacement", field_count)?;
        state.serialize_field("source_id", &placement.source_id)?;
        state.serialize_field("visible", &placement.visible)?;
        state.serialize_field("locked", &placement.locked)?;
        state.serialize_field("x", &placement.x)?;
        state.serialize_field("y", &placement.y)?;
        state.serialize_field("w", &placement.w)?;
        state.serialize_field("h", &placement.h)?;
        state.serialize_field("crop_left", &placement.crop_left)?;
        state.serialize_field("crop_top", &placement.crop_top)?;
        state.serialize_field("crop_right", &placement.crop_right)?;
        state.serialize_field("crop_bottom", &placement.crop_bottom)?;
        state.serialize_field("flip_horizontal", &placement.flip_horizontal)?;
        state.serialize_field("flip_vertical", &placement.flip_vertical)?;
        state.serialize_field("rotation", &placement.rotation)?;
        state.serialize_field("opacity", &placement.opacity)?;
        state.serialize_field("scale_filter", &placement.scale_filter)?;
        state.serialize_field("bounds_mode", &placement.bounds_mode)?;
        state.serialize_field("bounds_align_x", &placement.bounds_align_x)?;
        state.serialize_field("bounds_align_y", &placement.bounds_align_y)?;
        state.serialize_field("bounds_w", &placement.bounds_w)?;
        state.serialize_field("bounds_h", &placement.bounds_h)?;
        state.serialize_field("crop_to_bounds", &placement.crop_to_bounds)?;
        if self.include_fill {
            state.serialize_field("fill_enabled", &placement.fill_enabled)?;
            state.serialize_field("fill_color", &placement.fill_color)?;
        }
        state.serialize_field("stroke_enabled", &placement.stroke_enabled)?;
        state.serialize_field("stroke_color", &placement.stroke_color)?;
        state.serialize_field("stroke_width", &placement.stroke_width)?;
        state.serialize_field("stroke_align", &placement.stroke_align)?;
        state.serialize_field("corner_radius", &placement.corner_radius)?;
        state.serialize_field("drop_shadow_enabled", &placement.drop_shadow_enabled)?;
        state.serialize_field("drop_shadow_color", &placement.drop_shadow_color)?;
        state.serialize_field("drop_shadow_offset_x", &placement.drop_shadow_offset_x)?;
        state.serialize_field("drop_shadow_offset_y", &placement.drop_shadow_offset_y)?;
        state.serialize_field("drop_shadow_blur", &placement.drop_shadow_blur)?;
        state.serialize_field("shadows", &placement.shadows)?;
        state.serialize_field("filters", &placement.filters)?;
        state.end()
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
    #[serde(default)]
    color_space: Option<ColorSpace>,
    #[serde(default)]
    color_range: Option<ColorRange>,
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
        // Shared Profile-level color wins; otherwise fall back to legacy stream
        // settings, then legacy recording settings, then defaults.
        let mut recording = de.recording;
        let mut stream = de.stream;
        let color_space = de
            .color_space
            .or(stream.encoder.color_space)
            .or(recording.encoder.color_space)
            .unwrap_or_default();
        let color_range = de
            .color_range
            .or(stream.encoder.color_range)
            .or(recording.encoder.color_range)
            .unwrap_or_default();
        recording.encoder.color_space = None;
        recording.encoder.color_range = None;
        stream.encoder.color_space = None;
        stream.encoder.color_range = None;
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
                    locked: false,
                    x: legacy.x,
                    y: legacy.y,
                    w: legacy.w,
                    h: legacy.h,
                    crop_left: legacy.crop_left,
                    crop_top: legacy.crop_top,
                    crop_right: legacy.crop_right,
                    crop_bottom: legacy.crop_bottom,
                    flip_horizontal: false,
                    flip_vertical: false,
                    rotation: 0.0,
                    opacity: legacy.opacity,
                    scale_filter: ScaleFilter::Bilinear,
                    bounds_mode: BoundsMode::Auto,
                    bounds_align_x: HorizontalAlign::Center,
                    bounds_align_y: VerticalAlign::Center,
                    bounds_w: 0.0,
                    bounds_h: 0.0,
                    crop_to_bounds: false,
                    fill_enabled: false,
                    fill_color: default_placement_color(),
                    stroke_enabled: false,
                    stroke_color: default_placement_color(),
                    stroke_width: default_stroke_width(),
                    stroke_align: StrokeAlign::Inside,
                    corner_radius: 0.0,
                    drop_shadow_enabled: false,
                    drop_shadow_color: default_shadow_color(),
                    drop_shadow_offset_x: 0.0,
                    drop_shadow_offset_y: default_shadow_offset_y(),
                    drop_shadow_blur: default_shadow_blur(),
                    shadows: Vec::new(),
                    filters: Vec::new(),
                    backdrop_filters: Vec::new(),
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
            color_space,
            color_range,
            transitions: de.transitions,
            recording,
            stream,
        };
        profile.normalize();
        profile
    }
}

impl Profile {
    pub fn validate(&self) -> Result<(), String> {
        let recording_codec = EncoderCodec::from_id(&self.recording.codec);
        self.recording
            .encoder
            .validate(recording_codec)
            .map_err(|e| format!("recording.{e}"))?;
        let stream_codec = EncoderCodec::from_id(&self.stream.codec);
        self.stream
            .encoder
            .validate(stream_codec)
            .map_err(|e| format!("stream.{e}"))?;
        Ok(())
    }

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

    /// Background Removal configuration of a Camera Source while enabled.
    pub fn background_removal_config(&self, source_id: &str) -> Option<&BackgroundRemovalConfig> {
        self.source(source_id)
            .and_then(|source| match &source.kind {
                SourceKind::Camera {
                    background_removal, ..
                } if background_removal.enabled => Some(background_removal),
                _ => None,
            })
    }

    /// True when the Camera Source has Background Removal enabled.
    pub fn uses_background_removal(&self, source_id: &str) -> bool {
        self.background_removal_config(source_id).is_some()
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

    /// Converts legacy profile-level System/Microphone audio channels into
    /// audio-only Sources placed (visible) in every existing Scene, preserving
    /// channel id, name, volume, mute, monitoring, filters and device binding.
    pub fn migrate_legacy_audio_channels(&mut self) {
        if !self.audio_channels.iter().any(|c| {
            matches!(
                c.kind,
                AudioChannelKind::System | AudioChannelKind::Microphone
            )
        }) {
            return;
        }
        let canvas_w = self.canvas.width;
        let canvas_h = self.canvas.height;
        let mut used_ids: HashSet<String> = self.sources.iter().map(|s| s.id.clone()).collect();
        let mut next_idx = 1usize;
        let mut migrated_sources = Vec::new();
        let mut migrated_channels = Vec::with_capacity(self.audio_channels.len());
        for mut channel in std::mem::take(&mut self.audio_channels) {
            let source_channel_kind = match channel.kind {
                AudioChannelKind::System => Some(AudioChannelKind::AudioOutput),
                AudioChannelKind::Microphone => Some(AudioChannelKind::AudioInput),
                _ => None,
            };
            if let Some(channel_kind) = source_channel_kind {
                let mut source_id = format!("audio-src-{next_idx}");
                while used_ids.contains(&source_id) {
                    next_idx += 1;
                    source_id = format!("audio-src-{next_idx}");
                }
                next_idx += 1;
                used_ids.insert(source_id.clone());
                let device = channel.device.take().filter(|d| !d.is_empty());
                let kind = if channel_kind == AudioChannelKind::AudioOutput {
                    SourceKind::AudioOutput { device }
                } else {
                    SourceKind::AudioInput { device }
                };
                migrated_sources.push(SourceConfig::new(
                    source_id.clone(),
                    channel.name.clone(),
                    kind.clone(),
                ));
                for scene in &mut self.scenes {
                    if !scene.placements.iter().any(|p| p.source_id == source_id) {
                        scene.placements.push(SourcePlacement::new(
                            source_id.clone(),
                            &kind,
                            canvas_w,
                            canvas_h,
                        ));
                    }
                }
                channel.kind = channel_kind;
                channel.device = None;
                channel.source_id = Some(source_id);
            }
            migrated_channels.push(channel);
        }
        self.sources.extend(migrated_sources);
        self.audio_channels = migrated_channels;
    }

    /// Ensures every audio-only Source owns an Audio Channel, creating a
    /// default one for hand-edited profiles that omitted it.
    fn ensure_audio_source_channels(&mut self) {
        let missing: Vec<(String, String, AudioChannelKind)> = self
            .sources
            .iter()
            .filter_map(|source| {
                let kind = match source.kind {
                    SourceKind::AudioInput { .. } => AudioChannelKind::AudioInput,
                    SourceKind::AudioOutput { .. } => AudioChannelKind::AudioOutput,
                    _ => return None,
                };
                let has_channel = self
                    .audio_channels
                    .iter()
                    .any(|c| c.source_id.as_deref() == Some(source.id.as_str()));
                if has_channel {
                    None
                } else {
                    Some((source.id.clone(), source.name.clone(), kind))
                }
            })
            .collect();
        for (source_id, name, kind) in missing {
            let mut channel_id = format!("audio-{source_id}");
            let mut suffix = 2usize;
            while self.audio_channels.iter().any(|c| c.id == channel_id) {
                channel_id = format!("audio-{source_id}-{suffix}");
                suffix += 1;
            }
            let mut channel =
                AudioChannelConfig::new(channel_id, name, kind, None, Some(source_id));
            // Device lives on the Source for audio-only Sources.
            channel.device = None;
            self.audio_channels.push(channel);
        }
    }

    /// Enforces uniqueness invariants on a loaded profile: unique source ids,
    /// at most one placement per Source and Scene, no orphan Sources, no
    /// audio channels referencing missing Sources, and at most one Browser
    /// audio channel that exists whenever a Browser Source is present.
    pub fn normalize(&mut self) {
        self.canvas = self.canvas.normalized();
        self.migrate_legacy_audio_channels();
        let mut seen_sources = HashSet::new();
        self.sources.retain(|s| seen_sources.insert(s.id.clone()));
        for source in &mut self.sources {
            if let SourceKind::Camera {
                background_removal, ..
            } = &mut source.kind
            {
                *background_removal = background_removal.sanitized();
            }
            if !source.shuts_down_when_not_visible() {
                source.wait_until_loaded = false;
            }
            if !source.kind.supports_shutdown_when_not_visible() {
                source.shutdown_when_not_visible = false;
                source.wait_until_loaded = false;
            }
        }
        let source_ids: HashSet<String> = self.sources.iter().map(|s| s.id.clone()).collect();
        let solid_sources = solid_color_source_ids(&self.sources);
        for scene in &mut self.scenes {
            let mut seen_in_scene = HashSet::new();
            scene.placements.retain(|p| {
                source_ids.contains(&p.source_id) && seen_in_scene.insert(p.source_id.clone())
            });
            for placement in &mut scene.placements {
                placement.rotation = crate::bounds::normalize_rotation(placement.rotation);
                if solid_sources.contains(&placement.source_id) {
                    placement.fill_enabled = false;
                    placement.fill_color = default_placement_color();
                }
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
                for filter in &mut placement.filters {
                    *filter = filter.sanitized();
                }
                for filter in &mut placement.backdrop_filters {
                    *filter = filter.sanitized();
                }
            }
        }
        self.ensure_audio_source_channels();
        self.prune_orphan_sources();
        self.ensure_browser_channel();
    }

    /// Enforces the shared Browser channel invariant: at most one Browser
    /// channel exists (the first is kept and duplicates are dropped), and a
    /// default channel is created when any Browser Source is present and none
    /// exists. Existing Browser channels are kept when no Browser Source is
    /// present so their mixer settings survive.
    pub fn ensure_browser_channel(&mut self) {
        let mut kept = false;
        self.audio_channels.retain(|channel| {
            if channel.kind != AudioChannelKind::Browser {
                return true;
            }
            if kept {
                false
            } else {
                kept = true;
                true
            }
        });
        let has_browser_source = self
            .sources
            .iter()
            .any(|source| matches!(source.kind, SourceKind::Browser { .. }));
        if !has_browser_source || kept {
            return;
        }
        let mut id = "browser".to_string();
        let mut suffix = 2usize;
        while self.audio_channels.iter().any(|c| c.id == id) {
            id = format!("browser-{suffix}");
            suffix += 1;
        }
        self.audio_channels.push(AudioChannelConfig::new(
            id,
            "Browser".to_string(),
            AudioChannelKind::Browser,
            Some("camerino_browser.monitor".to_string()),
            None,
        ));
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

pub fn web_token_path() -> PathBuf {
    config_dir().join("web-token")
}

pub fn web_sessions_path() -> PathBuf {
    config_dir().join("web-sessions")
}

/// Persistent user data directory for the shared Browser session (cookies,
/// localStorage, IndexedDB, service workers, cache).
pub fn browser_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_DATA_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("camerino").join("browser");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("camerino")
        .join("browser")
}

pub fn browser_cache_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CACHE_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("camerino").join("browser");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join(".cache")
        .join("camerino")
        .join("browser")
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
    let mut global = global.clone();
    global.preview = global.preview.clamped();
    global.web = global.web.clamped();
    global.snapping = global.snapping.clamped();
    let text = toml::to_string_pretty(&global).map_err(|e| e.to_string())?;
    atomic_write(&global_config_path(), &text)
}

pub fn load_global() -> GlobalConfig {
    let path = global_config_path();
    match fs::read_to_string(&path) {
        Ok(text) => {
            let mut global: GlobalConfig = toml::from_str(&text).unwrap_or_default();
            global.preview = global.preview.clamped();
            global.web = global.web.clamped();
            global.snapping = global.snapping.clamped();
            global
        }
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

fn profile_text_needs_migration(text: &str) -> bool {
    let Ok(value) = toml::from_str::<toml::Value>(text) else {
        return false;
    };
    let Some(table) = value.as_table() else {
        return false;
    };
    let has_shared = table.contains_key("color_space") && table.contains_key("color_range");
    let has_legacy = ["recording", "stream"].iter().any(|section| {
        table
            .get(*section)
            .and_then(toml::Value::as_table)
            .is_some_and(|section| {
                [
                    "color_space",
                    "color_range",
                    "width",
                    "height",
                    "fps",
                    "scale_filter",
                ]
                .iter()
                .any(|key| section.contains_key(*key))
            })
    });
    let canvas_needs_normalization = table
        .get("canvas")
        .and_then(|value| {
            let parsed: Result<CanvasConfig, _> = value.clone().try_into();
            parsed.ok()
        })
        .is_some_and(|canvas| canvas.normalized() != canvas);
    has_legacy || !has_shared || canvas_needs_normalization
}

fn parse_profile_text(name: &str, text: &str) -> Result<Profile, String> {
    let profile: Profile =
        toml::from_str(text).map_err(|e| format!("Invalid profile '{name}': {e}"))?;
    profile
        .validate()
        .map_err(|e| format!("Invalid profile '{name}': {e}"))?;
    Ok(profile)
}

fn read_profile_file(name: &str) -> Result<(Profile, bool), String> {
    let name = sanitize_profile_name(name)?;
    let path = profile_path(&name)?;
    let text = fs::read_to_string(&path).map_err(|_| format!("Profile '{name}' does not exist"))?;
    let profile = parse_profile_text(&name, &text)?;
    Ok((profile, profile_text_needs_migration(&text)))
}

pub fn load_profile(name: &str) -> Result<Profile, String> {
    let name = sanitize_profile_name(name)?;
    let (profile, needs_migration) = read_profile_file(&name)?;
    if needs_migration {
        if let Err(e) = save_profile(&name, &profile) {
            log::warn!("could not migrate profile settings for profile '{name}': {e}");
        }
    }
    Ok(profile)
}

/// Rewrites a profile file when it still uses legacy per-Output keys, lacks the
/// shared Profile-level color keys, or has a Canvas outside the encoder-compatible
/// limits. Returns whether it rewrote the file.
pub fn migrate_profile_settings(name: &str) -> Result<bool, String> {
    let name = sanitize_profile_name(name)?;
    let (profile, needs_migration) = read_profile_file(&name)?;
    if !needs_migration {
        return Ok(false);
    }
    save_profile(&name, &profile)?;
    Ok(true)
}

/// Migrates every profile file, returning per-profile errors so startup can report
/// them without blocking.
pub fn migrate_all_profile_settings() -> Vec<String> {
    list_profiles()
        .into_iter()
        .filter_map(|name| migrate_profile_settings(&name).err())
        .collect()
}

pub fn save_profile(name: &str, profile: &Profile) -> Result<(), String> {
    let name = sanitize_profile_name(name)?;
    profile
        .validate()
        .map_err(|e| format!("Invalid profile '{name}': {e}"))?;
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

pub fn create_profile_with_store(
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

pub fn duplicate_profile_with_store(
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

pub fn rename_profile_with_store(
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

pub fn delete_profile_with_store(store: &dyn SecretStore, name: &str) -> Result<(), String> {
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
        assert!(parsed.recording.use_stream_encoder);
        assert_eq!(parsed.stream.bitrate_kbps, 6000);
        assert!(parsed.stream.adaptive_bitrate);
        assert!(!parsed.recording.split_on_stream_bitrate_change);
        assert!(!parsed.recording.record_while_streaming);
        assert!(!parsed.recording.keep_recording_after_stream);
        let value: toml::Value = toml::from_str(&text).unwrap();
        for section in ["recording", "stream"] {
            let section = value[section].as_table().unwrap();
            for key in ["width", "height", "fps", "scale_filter"] {
                assert!(
                    !section.contains_key(key),
                    "default profile should not serialize {section:?}.{key}"
                );
            }
        }

        let legacy_text = text.replace("use_stream_encoder = true\n", "");
        let legacy: Profile = toml::from_str(&legacy_text).unwrap();
        assert!(legacy.recording.use_stream_encoder);

        let legacy_adaptive = text
            .replace("adaptive_bitrate = true\n", "")
            .replace("split_on_stream_bitrate_change = false\n", "");
        let legacy_adaptive: Profile = toml::from_str(&legacy_adaptive).unwrap();
        assert!(legacy_adaptive.stream.adaptive_bitrate);
        assert!(!legacy_adaptive.recording.split_on_stream_bitrate_change);

        let disabled_text = text.replace("use_stream_encoder = true", "use_stream_encoder = false");
        let disabled: Profile = toml::from_str(&disabled_text).unwrap();
        assert!(!disabled.recording.use_stream_encoder);

        let legacy_stream_recording = text
            .replace("record_while_streaming = false\n", "")
            .replace("keep_recording_after_stream = false\n", "");
        let legacy_stream_recording: Profile = toml::from_str(&legacy_stream_recording).unwrap();
        assert!(!legacy_stream_recording.recording.record_while_streaming);
        assert!(
            !legacy_stream_recording
                .recording
                .keep_recording_after_stream
        );

        let enabled_text = text
            .replace(
                "record_while_streaming = false",
                "record_while_streaming = true",
            )
            .replace(
                "keep_recording_after_stream = false",
                "keep_recording_after_stream = true",
            );
        let enabled: Profile = toml::from_str(&enabled_text).unwrap();
        assert!(enabled.recording.record_while_streaming);
        assert!(enabled.recording.keep_recording_after_stream);
    }

    #[test]
    fn shutdown_when_not_visible_roundtrips_only_for_live_visual_sources() {
        let media = SourceKind::Media {
            path: "/tmp/clip.mp4".into(),
            loop_playback: true,
        };
        let mut src = SourceConfig::new("clip", "Clip", media);
        assert!(!src.shuts_down_when_not_visible());
        let text = toml::to_string_pretty(&src).unwrap();
        assert!(!text.contains("shutdown_when_not_visible"));

        src.shutdown_when_not_visible = true;
        assert!(src.shuts_down_when_not_visible());
        let text = toml::to_string_pretty(&src).unwrap();
        assert!(text.contains("shutdown_when_not_visible = true"));
        assert!(!text.contains("wait_until_loaded"));
        src.wait_until_loaded = true;
        assert!(src.waits_until_loaded());
        let text = toml::to_string_pretty(&src).unwrap();
        assert!(text.contains("wait_until_loaded = true"));
        let parsed: SourceConfig = toml::from_str(&text).unwrap();
        assert_eq!(parsed, src);

        let mut no_shutdown = src.clone();
        no_shutdown.shutdown_when_not_visible = false;
        assert!(!no_shutdown.waits_until_loaded());
        let kind = no_shutdown.kind.clone();
        let mut profile = Profile::default();
        profile.sources.push(no_shutdown);
        profile.scenes[0]
            .placements
            .push(SourcePlacement::new("clip", &kind, 1920, 1080));
        profile.normalize();
        assert!(!profile.sources[0].wait_until_loaded);

        for kind in [
            SourceKind::Browser {
                mode: BrowserMode::Url,
                url: "https://example.com".into(),
                path: String::new(),
                html: String::new(),
                css: String::new(),
                js: String::new(),
                transparent: false,
                muted: false,
                base_width: 640,
                base_height: 360,
            },
            SourceKind::Camera {
                node_id: 1,
                node_name: "cam".into(),
                format: None,
                controls: BTreeMap::new(),
                background_removal: BackgroundRemovalConfig::default(),
            },
            SourceKind::Monitor {
                restore_token: None,
            },
            SourceKind::Window {
                restore_token: None,
            },
        ] {
            let mut source = SourceConfig::new("id", "Name", kind);
            source.shutdown_when_not_visible = true;
            assert!(source.shuts_down_when_not_visible());
        }

        let mut profile = Profile::default();
        let mut solid = SourceConfig::new(
            "bg",
            "BG",
            SourceKind::SolidColor {
                color: "#112233".into(),
            },
        );
        solid.shutdown_when_not_visible = true;
        solid.wait_until_loaded = true;
        profile.sources.push(solid);
        let mut mic = SourceConfig::new("mic", "Mic", SourceKind::AudioInput { device: None });
        mic.shutdown_when_not_visible = true;
        mic.wait_until_loaded = true;
        profile.sources.push(mic);
        profile.normalize();
        assert!(profile
            .sources
            .iter()
            .all(|source| !source.shutdown_when_not_visible && !source.wait_until_loaded));
    }

    #[test]
    fn camera_source_settings_roundtrip() {
        let mut controls = BTreeMap::new();
        controls.insert("brightness".to_string(), 12);
        controls.insert("white_balance_temperature".to_string(), 4600);
        let src = SourceConfig::new(
            "cam1",
            "Camera",
            SourceKind::Camera {
                node_id: 91,
                node_name: "v4l2_input.test".to_string(),
                format: Some(CameraFormat {
                    width: 1920,
                    height: 1080,
                    fps: 60,
                }),
                controls,
                background_removal: BackgroundRemovalConfig {
                    enabled: true,
                    model: BackgroundRemovalModel::ModNet,
                    feather: 25.0,
                    smoothing: 75.0,
                },
            },
        );
        let text = toml::to_string_pretty(&src).unwrap();
        assert!(text.contains("background_removal"));
        let parsed: SourceConfig = toml::from_str(&text).unwrap();
        assert_eq!(src, parsed);

        let auto = SourceConfig::new(
            "cam2",
            "Camera",
            SourceKind::Camera {
                node_id: 0,
                node_name: String::new(),
                format: None,
                controls: BTreeMap::new(),
                background_removal: BackgroundRemovalConfig::default(),
            },
        );
        let text = toml::to_string_pretty(&auto).unwrap();
        assert!(!text.contains("format"));
        assert!(!text.contains("controls"));
        assert!(!text.contains("background_removal"));
        let parsed: SourceConfig = toml::from_str(&text).unwrap();
        assert_eq!(auto, parsed);

        let legacy: SourceConfig =
            toml::from_str("id = \"cam\"\nname = \"Camera\"\ntype = \"camera\"\n").unwrap();
        assert!(matches!(
            legacy.kind,
            SourceKind::Camera { node_id: 0, ref node_name, format: None, ref controls, ref background_removal }
                if node_name.is_empty() && controls.is_empty() && *background_removal == BackgroundRemovalConfig::default()
        ));
    }

    #[test]
    fn encoder_settings_roundtrip_and_resolve_codec_defaults() {
        let legacy: Profile = toml::from_str("[recording]\ncodec = \"libx264\"\n").unwrap();
        assert_eq!(legacy.recording.encoder, EncoderConfig::default());
        assert_eq!(legacy.color_space, ColorSpace::Bt709);
        assert_eq!(legacy.color_range, ColorRange::Limited);
        let resolved = legacy
            .recording
            .encoder
            .resolved(EncoderCodec::LibX264, EncoderOutput::Recording);
        assert_eq!(resolved.preset, EncoderPreset::Medium);
        assert_eq!(resolved.tune, EncoderTune::None);
        assert_eq!(resolved.encoder_profile, EncoderProfile::Auto);
        assert_eq!(resolved.b_frames, 3);
        assert_eq!(resolved.multipass, EncoderMultipass::Disabled);
        assert_eq!(resolved.lookahead, -1);
        assert_eq!(resolved.aq, EncoderAq::Fast);
        assert_eq!(resolved.x264_threads, default_x264_threads());

        let stream =
            EncoderConfig::default().resolved(EncoderCodec::LibX264, EncoderOutput::Streaming);
        assert_eq!(stream.preset, EncoderPreset::Veryfast);
        assert_eq!(stream.tune, EncoderTune::Zerolatency);

        let nvenc =
            EncoderConfig::default().resolved(EncoderCodec::H264Nvenc, EncoderOutput::Recording);
        assert_eq!(nvenc.preset, EncoderPreset::P4);
        assert_eq!(nvenc.tune, EncoderTune::Hq);
        assert_eq!(nvenc.b_frames, 3);
        assert_eq!(nvenc.lookahead, 0);
        assert_eq!(nvenc.aq, EncoderAq::Off);

        let hevc =
            EncoderConfig::default().resolved(EncoderCodec::HevcNvenc, EncoderOutput::Recording);
        assert_eq!(hevc.b_frames, 0);

        let mut profile = Profile::default();
        profile.recording.codec = "hevc_nvenc".into();
        profile.color_space = ColorSpace::Bt601;
        profile.color_range = ColorRange::Full;
        profile.recording.encoder = EncoderConfig {
            preset: Some(EncoderPreset::P7),
            tune: Some(EncoderTune::Uhq),
            encoder_profile: Some(EncoderProfile::Main),
            b_frames: Some(4),
            multipass: Some(EncoderMultipass::Fullres),
            lookahead: Some(24),
            aq: Some(EncoderAq::SpatialTemporal),
            x264_threads: Some(12),
            ..Default::default()
        };
        let text = toml::to_string_pretty(&profile).unwrap();
        assert!(text.contains("preset = \"p7\""));
        assert!(text.contains("encoder_profile = \"main\""));
        assert!(text.contains("b_frames = 4"));
        assert!(text.contains("aq = \"spatial_temporal\""));
        assert!(text.contains("x264_threads = 12"));
        let value: toml::Value = toml::from_str(&text).unwrap();
        let table = value.as_table().unwrap();
        assert_eq!(table["color_space"].as_str(), Some("bt601"));
        assert_eq!(table["color_range"].as_str(), Some("full"));
        let recording = table["recording"].as_table().unwrap();
        assert!(!recording.contains_key("color_space"));
        assert!(!recording.contains_key("color_range"));
        let stream = table["stream"].as_table().unwrap();
        assert!(!stream.contains_key("color_space"));
        assert!(!stream.contains_key("color_range"));
        let parsed: Profile = toml::from_str(&text).unwrap();
        assert_eq!(parsed, profile);
    }

    #[test]
    fn encoder_settings_reject_invalid_values_and_ignore_inapplicable_ones() {
        let bad: Result<Profile, _> = toml::from_str("[recording]\npreset = \"bogus\"\n");
        assert!(bad.is_err());
        let bad_color: Result<Profile, _> =
            toml::from_str("[recording]\ncolor_space = \"bogus\"\n");
        assert!(bad_color.is_err());
        let bad_shared_color: Result<Profile, _> = toml::from_str("color_space = \"bogus\"\n");
        assert!(bad_shared_color.is_err());
        let legacy_scale: Profile =
            toml::from_str("[stream]\nscale_filter = \"lanczos\"\n").unwrap();
        assert!(!toml::to_string_pretty(&legacy_scale)
            .unwrap()
            .contains("scale_filter"));

        let mut profile = Profile::default();
        profile.recording.encoder.b_frames = Some(5);
        assert!(profile.validate().is_err());
        profile.recording.codec = "libx264".into();
        profile.recording.encoder.b_frames = Some(16);
        profile.recording.encoder.lookahead = Some(-1);
        assert!(profile.validate().is_ok());
        profile.recording.encoder.x264_threads = Some(0);
        assert!(profile.validate().is_ok());
        profile.recording.encoder.x264_threads = Some(MAX_X264_THREADS);
        assert!(profile.validate().is_ok());
        let auto = EncoderConfig {
            x264_threads: Some(0),
            ..Default::default()
        }
        .resolved(EncoderCodec::LibX264, EncoderOutput::Recording);
        assert_eq!(auto.x264_threads, default_x264_threads());
        let explicit = EncoderConfig {
            x264_threads: Some(6),
            ..Default::default()
        }
        .resolved(EncoderCodec::LibX264, EncoderOutput::Recording);
        assert_eq!(explicit.x264_threads, 6);
        profile.recording.encoder.x264_threads = Some(MAX_X264_THREADS + 1);
        assert!(profile.validate().is_err());
        profile.recording.encoder.x264_threads = Some(3);
        profile.recording.encoder.b_frames = Some(17);
        assert!(profile.validate().is_err());
        profile.recording.encoder.b_frames = Some(3);
        profile.recording.encoder.lookahead = Some(-2);
        assert!(profile.validate().is_err());
        profile.recording.encoder.lookahead = Some(251);
        assert!(profile.validate().is_err());

        profile.recording.codec = "h264_nvenc".into();
        profile.recording.encoder.lookahead = Some(33);
        assert!(profile.validate().is_err());
        profile.recording.encoder.lookahead = Some(-1);
        assert!(profile.validate().is_err());
        profile.recording.codec = "hevc_nvenc".into();
        profile.recording.encoder.lookahead = Some(0);
        profile.recording.encoder.b_frames = Some(1);
        assert!(profile.validate().is_err());
        profile.recording.encoder.b_frames = Some(0);
        assert!(profile.validate().is_ok());

        let inapplicable = EncoderConfig {
            preset: Some(EncoderPreset::P4),
            tune: Some(EncoderTune::Hq),
            encoder_profile: Some(EncoderProfile::High),
            b_frames: Some(10),
            multipass: Some(EncoderMultipass::Fullres),
            lookahead: Some(-1),
            aq: Some(EncoderAq::Spatial),
            x264_threads: Some(24),
            ..Default::default()
        };
        let resolved = inapplicable.resolved(EncoderCodec::LibX264, EncoderOutput::Recording);
        assert_eq!(resolved.preset, EncoderPreset::Medium);
        assert_eq!(resolved.tune, EncoderTune::None);
        assert_eq!(resolved.encoder_profile, EncoderProfile::High);
        assert_eq!(resolved.b_frames, 10);
        assert_eq!(resolved.multipass, EncoderMultipass::Disabled);
        assert_eq!(resolved.lookahead, -1);
        assert_eq!(resolved.aq, EncoderAq::Fast);
        assert_eq!(resolved.x264_threads, 24);

        let hevc = inapplicable.resolved(EncoderCodec::HevcNvenc, EncoderOutput::Recording);
        assert_eq!(hevc.preset, EncoderPreset::P4);
        assert_eq!(hevc.tune, EncoderTune::Hq);
        assert_eq!(hevc.encoder_profile, EncoderProfile::Auto);
        assert_eq!(hevc.b_frames, 0);
        assert_eq!(hevc.multipass, EncoderMultipass::Fullres);
        assert_eq!(hevc.lookahead, 0);
        assert_eq!(hevc.aq, EncoderAq::Spatial);
    }

    #[test]
    fn shared_output_color_settings_migrate_legacy_precedence() {
        let defaults: Profile = toml::from_str("[stream]\ncodec = \"libx264\"\n").unwrap();
        assert_eq!(defaults.color_space, ColorSpace::Bt709);
        assert_eq!(defaults.color_range, ColorRange::Limited);

        let recording_only: Profile =
            toml::from_str("[recording]\ncolor_space = \"bt601\"\ncolor_range = \"full\"\n")
                .unwrap();
        assert_eq!(recording_only.color_space, ColorSpace::Bt601);
        assert_eq!(recording_only.color_range, ColorRange::Full);

        let stream_wins: Profile = toml::from_str(concat!(
            "[recording]\ncolor_space = \"bt601\"\ncolor_range = \"full\"\n",
            "[stream]\ncolor_space = \"bt709\"\ncolor_range = \"limited\"\n",
        ))
        .unwrap();
        assert_eq!(stream_wins.color_space, ColorSpace::Bt709);
        assert_eq!(stream_wins.color_range, ColorRange::Limited);

        let per_field: Profile = toml::from_str(
            "[recording]\ncolor_space = \"bt601\"\n[stream]\ncolor_range = \"full\"\n",
        )
        .unwrap();
        assert_eq!(per_field.color_space, ColorSpace::Bt601);
        assert_eq!(per_field.color_range, ColorRange::Full);

        let shared_wins: Profile = toml::from_str(concat!(
            "color_space = \"bt601\"\ncolor_range = \"full\"\n",
            "[recording]\ncolor_space = \"bt709\"\ncolor_range = \"limited\"\n",
            "[stream]\ncolor_space = \"bt709\"\ncolor_range = \"limited\"\n",
        ))
        .unwrap();
        assert_eq!(shared_wins.color_space, ColorSpace::Bt601);
        assert_eq!(shared_wins.color_range, ColorRange::Full);
        assert!(shared_wins.recording.encoder.color_space.is_none());
        assert!(shared_wins.stream.encoder.color_range.is_none());

        let text = toml::to_string_pretty(&shared_wins).unwrap();
        let value: toml::Value = toml::from_str(&text).unwrap();
        let table = value.as_table().unwrap();
        assert_eq!(table["color_space"].as_str(), Some("bt601"));
        assert_eq!(table["color_range"].as_str(), Some("full"));
        for section in ["recording", "stream"] {
            let section = table[section].as_table().unwrap();
            assert!(!section.contains_key("color_space"));
            assert!(!section.contains_key("color_range"));
        }
    }

    #[test]
    fn canvas_settings_normalize_to_encoder_compatible_limits() {
        assert_eq!(
            CanvasConfig {
                width: 1921,
                height: 90,
                fps: 0,
            }
            .normalized(),
            CanvasConfig {
                width: 1924,
                height: 92,
                fps: 1,
            }
        );
        assert_eq!(
            CanvasConfig {
                width: 0,
                height: 0,
                fps: 0,
            }
            .normalized(),
            CanvasConfig {
                width: 160,
                height: 92,
                fps: 1,
            }
        );
        assert_eq!(
            CanvasConfig {
                width: 9000,
                height: 9000,
                fps: 500,
            }
            .normalized(),
            CanvasConfig {
                width: 7680,
                height: 4320,
                fps: 240,
            }
        );
        let profile: Profile =
            toml::from_str("[canvas]\nwidth = 321\nheight = 181\nfps = 0\n").unwrap();
        assert_eq!(
            profile.canvas,
            CanvasConfig {
                width: 324,
                height: 184,
                fps: 1,
            }
        );
    }

    #[test]
    fn legacy_output_geometry_and_scaling_filter_keys_are_dropped() {
        let profile: Profile = toml::from_str(concat!(
            "[canvas]\nwidth = 1280\nheight = 720\nfps = 30\n\n",
            "[recording]\ncodec = \"h264_nvenc\"\nwidth = 640\nheight = 360\nfps = 15\nscale_filter = \"area\"\n\n",
            "[stream]\nurl = \"rtmp://example.invalid/app\"\nwidth = 800\nheight = 450\nfps = 20\nscale_filter = \"bicubic\"\n",
        ))
        .unwrap();
        assert_eq!(
            profile.canvas,
            CanvasConfig {
                width: 1280,
                height: 720,
                fps: 30,
            }
        );
        let saved = toml::to_string_pretty(&profile).unwrap();
        let value: toml::Value = toml::from_str(&saved).unwrap();
        for section in ["recording", "stream"] {
            let section = value[section].as_table().unwrap();
            for key in ["width", "height", "fps", "scale_filter"] {
                assert!(!section.contains_key(key), "{section:?} still has {key}");
            }
        }
        assert_eq!(profile, toml::from_str::<Profile>(&saved).unwrap());
    }

    #[test]
    fn profile_files_migrate_legacy_settings() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = TempConfigDir::new("settings-migrate");
        fs::create_dir_all(profiles_dir()).unwrap();
        let legacy_text = concat!(
            "[canvas]\nwidth = 1921\nheight = 90\nfps = 0\n\n",
            "[recording]\ncodec = \"h264_nvenc\"\nwidth = 1280\nheight = 720\nfps = 30\nscale_filter = \"area\"\ncolor_space = \"bt601\"\ncolor_range = \"full\"\n\n",
            "[stream]\nurl = \"rtmp://example.invalid/app\"\nwidth = 640\nheight = 360\nfps = 15\nscale_filter = \"nearest\"\ncolor_space = \"bt709\"\ncolor_range = \"limited\"\n",
        );
        fs::write(profile_path("legacy").unwrap(), legacy_text).unwrap();
        fs::write(profile_path("broken").unwrap(), "color_space = \"bogus\"\n").unwrap();

        let current = Profile {
            color_space: ColorSpace::Bt601,
            color_range: ColorRange::Full,
            ..Default::default()
        };
        save_profile("current", &current).unwrap();
        let before = fs::read_to_string(profile_path("current").unwrap()).unwrap();

        let errors = migrate_all_profile_settings();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("broken"), "{errors:?}");

        let migrated_text = fs::read_to_string(profile_path("legacy").unwrap()).unwrap();
        let value: toml::Value = toml::from_str(&migrated_text).unwrap();
        let table = value.as_table().unwrap();
        assert_eq!(table["color_space"].as_str(), Some("bt709"));
        assert_eq!(table["color_range"].as_str(), Some("limited"));
        assert_eq!(table["canvas"]["width"].as_integer(), Some(1924));
        assert_eq!(table["canvas"]["height"].as_integer(), Some(92));
        assert_eq!(table["canvas"]["fps"].as_integer(), Some(1));
        for section in ["recording", "stream"] {
            let section = table[section].as_table().unwrap();
            for key in [
                "color_space",
                "color_range",
                "width",
                "height",
                "fps",
                "scale_filter",
            ] {
                assert!(!section.contains_key(key), "{section:?} still has {key}");
            }
        }
        assert_eq!(
            fs::read_to_string(profile_path("current").unwrap()).unwrap(),
            before
        );

        // Loading an old or hand-edited file also migrates it on disk.
        fs::write(profile_path("legacy").unwrap(), legacy_text).unwrap();
        let loaded = load_profile("legacy").unwrap();
        assert_eq!(loaded.color_space, ColorSpace::Bt709);
        assert_eq!(loaded.color_range, ColorRange::Limited);
        assert_eq!(
            loaded.canvas,
            CanvasConfig {
                width: 1924,
                height: 92,
                fps: 1,
            }
        );
        let reloaded_text = fs::read_to_string(profile_path("legacy").unwrap()).unwrap();
        assert!(reloaded_text.contains("color_space = \"bt709\""));
        assert!(!reloaded_text.contains("color_space = \"bt601\""));
        assert!(!reloaded_text.contains("scale_filter"));
    }

    #[test]
    fn global_config_confirm_stream_start_defaults_and_roundtrips() {
        let legacy: GlobalConfig = toml::from_str(
            "active_profile = \"default\"\non_window_close = \"background\"\n[tray]\nheadless = true\n",
        )
        .unwrap();
        assert!(legacy.confirm_stream_start);
        assert!(legacy.confirm_stream_stop);

        let disabled: GlobalConfig = toml::from_str(
            "active_profile = \"default\"\nconfirm_stream_start = false\nconfirm_stream_stop = false\n",
        )
        .unwrap();
        assert!(!disabled.confirm_stream_start);
        assert!(!disabled.confirm_stream_stop);

        let independent: GlobalConfig =
            toml::from_str("active_profile = \"default\"\nconfirm_stream_stop = false\n").unwrap();
        assert!(independent.confirm_stream_start);
        assert!(!independent.confirm_stream_stop);

        let text = toml::to_string_pretty(&GlobalConfig::default()).unwrap();
        assert!(text.contains("confirm_stream_start = true"));
        assert!(text.contains("confirm_stream_stop = true"));
        assert!(text.contains("[preview]"));
        assert!(text.contains("enabled = true"));
        assert!(text.contains("max_width = 480"));
        assert!(text.contains("max_height = 300"));
        assert!(text.contains("fps = 30"));
        let roundtrip: GlobalConfig = toml::from_str(&text).unwrap();
        assert_eq!(roundtrip, GlobalConfig::default());
    }

    #[test]
    fn global_config_tray_defaults_and_roundtrips() {
        let legacy: GlobalConfig =
            toml::from_str("active_profile = \"default\"\n[tray]\nheadless = false\n").unwrap();
        assert!(legacy.tray.always);
        assert!(!legacy.tray.headless);

        let disabled: GlobalConfig =
            toml::from_str("active_profile = \"default\"\n[tray]\nalways = false\n").unwrap();
        assert!(!disabled.tray.always);
        assert!(disabled.tray.headless);

        let text = toml::to_string_pretty(&GlobalConfig::default()).unwrap();
        assert!(text.contains("[tray]"));
        assert!(text.contains("always = true"));
        assert!(text.contains("headless = true"));
        let roundtrip: GlobalConfig = toml::from_str(&text).unwrap();
        assert_eq!(roundtrip, GlobalConfig::default());
    }

    #[test]
    fn global_config_snapping_defaults_roundtrip_and_clamps() {
        let legacy: GlobalConfig =
            toml::from_str("active_profile = \"default\"\non_window_close = \"background\"\n")
                .unwrap();
        assert_eq!(legacy.snapping, SnappingConfig::default());
        assert!(legacy.snapping.enabled);
        assert!(legacy.snapping.snap_to_canvas);
        assert!(legacy.snapping.snap_to_placements);
        assert_eq!(legacy.snapping.distance_px, 8);

        let partial: GlobalConfig = toml::from_str(
            "active_profile = \"default\"\n[snapping]\nenabled = false\ndistance_px = 12\n",
        )
        .unwrap();
        assert!(!partial.snapping.enabled);
        assert!(partial.snapping.snap_to_canvas);
        assert!(partial.snapping.snap_to_placements);
        assert_eq!(partial.snapping.distance_px, 12);

        let text = toml::to_string_pretty(&GlobalConfig::default()).unwrap();
        assert!(text.contains("[snapping]"));
        assert!(text.contains("distance_px = 8"));
        let roundtrip: GlobalConfig = toml::from_str(&text).unwrap();
        assert_eq!(roundtrip, GlobalConfig::default());

        let low = SnappingConfig {
            distance_px: 0,
            ..SnappingConfig::default()
        }
        .clamped();
        assert_eq!(low.distance_px, MIN_SNAP_DISTANCE);

        let high = SnappingConfig {
            distance_px: 999,
            ..SnappingConfig::default()
        }
        .clamped();
        assert_eq!(high.distance_px, MAX_SNAP_DISTANCE);
    }

    #[test]
    fn global_config_preview_defaults_roundtrip_and_clamps() {
        let legacy: GlobalConfig =
            toml::from_str("active_profile = \"default\"\non_window_close = \"background\"\n")
                .unwrap();
        assert_eq!(legacy.preview, PreviewConfig::default());
        assert!(legacy.preview.enabled);

        let partial: GlobalConfig = toml::from_str(
            "active_profile = \"default\"\n[preview]\nenabled = false\nmax_width = 960\n",
        )
        .unwrap();
        assert!(!partial.preview.enabled);
        assert_eq!(partial.preview.max_width, 960);
        assert_eq!(partial.preview.max_height, 300);
        assert_eq!(partial.preview.fps, 30);

        let low = PreviewConfig {
            enabled: false,
            max_width: 1,
            max_height: 1,
            fps: 0,
        }
        .clamped();
        assert!(!low.enabled);
        assert_eq!(low.max_width, MIN_PREVIEW_WIDTH);
        assert_eq!(low.max_height, MIN_PREVIEW_HEIGHT);
        assert_eq!(low.fps, MIN_PREVIEW_FPS);

        let high = PreviewConfig {
            enabled: true,
            max_width: 9999,
            max_height: 9999,
            fps: 9999,
        }
        .clamped();
        assert!(high.enabled);
        assert_eq!(high.max_width, MAX_PREVIEW_WIDTH);
        assert_eq!(high.max_height, MAX_PREVIEW_HEIGHT);
        assert_eq!(high.fps, MAX_PREVIEW_FPS);
    }

    #[test]
    fn global_config_web_defaults_roundtrip_and_clamps() {
        let legacy: GlobalConfig =
            toml::from_str("active_profile = \"default\"\non_window_close = \"background\"\n")
                .unwrap();
        assert_eq!(legacy.web, WebConfig::default());
        assert!(legacy.web.enabled);
        assert_eq!(legacy.web.bind, "127.0.0.1");
        assert_eq!(legacy.web.port, 8765);
        assert!(legacy.web.preview_enabled);
        assert_eq!(legacy.web.preview_fps, 15);
        assert_eq!(legacy.web.preview_max_width, 1280);
        assert_eq!(legacy.web.preview_max_height, 720);
        assert_eq!(legacy.web.preview_quality, 80);
        assert_eq!(legacy.web.max_viewers, 4);

        let partial: GlobalConfig = toml::from_str(
            "active_profile = \"default\"\n[web]\nenabled = false\nbind = \"0.0.0.0\"\nport = 9000\nmax_viewers = 2\n",
        )
        .unwrap();
        assert!(!partial.web.enabled);
        assert_eq!(partial.web.bind, "0.0.0.0");
        assert_eq!(partial.web.port, 9000);
        assert!(partial.web.preview_enabled);
        assert_eq!(partial.web.preview_fps, 15);
        assert_eq!(partial.web.max_viewers, 2);

        let disabled_preview: GlobalConfig =
            toml::from_str("active_profile = \"default\"\n[web]\npreview_enabled = false\n")
                .unwrap();
        assert!(!disabled_preview.web.preview_enabled);

        let text = toml::to_string_pretty(&GlobalConfig::default()).unwrap();
        assert!(text.contains("[web]"));
        assert!(text.contains("bind = \"127.0.0.1\""));
        assert!(text.contains("port = 8765"));
        assert!(text.contains("preview_enabled = true"));
        let roundtrip: GlobalConfig = toml::from_str(&text).unwrap();
        assert_eq!(roundtrip, GlobalConfig::default());

        let invalid_bind = WebConfig {
            bind: "example.com".into(),
            ..WebConfig::default()
        }
        .clamped();
        assert_eq!(invalid_bind.bind, "127.0.0.1");
        let ipv6 = WebConfig {
            bind: " ::1 ".into(),
            ..WebConfig::default()
        }
        .clamped();
        assert_eq!(ipv6.bind, "::1");
        assert!(ipv6.is_loopback());

        let low = WebConfig {
            port: 0,
            preview_fps: 0,
            preview_max_width: 1,
            preview_max_height: 1,
            preview_quality: 0,
            max_viewers: 0,
            ..WebConfig::default()
        }
        .clamped();
        assert_eq!(low.port, MIN_WEB_PORT);
        assert_eq!(low.preview_fps, MIN_WEB_PREVIEW_FPS);
        assert_eq!(low.preview_max_width, MIN_WEB_PREVIEW_WIDTH);
        assert_eq!(low.preview_max_height, MIN_WEB_PREVIEW_HEIGHT);
        assert_eq!(low.preview_quality, MIN_WEB_PREVIEW_QUALITY);
        assert_eq!(low.max_viewers, MIN_WEB_VIEWERS);

        let high = WebConfig {
            port: 99999,
            preview_fps: 999,
            preview_max_width: 99999,
            preview_max_height: 99999,
            preview_quality: 999,
            max_viewers: 999,
            ..WebConfig::default()
        }
        .clamped();
        assert_eq!(high.port, MAX_WEB_PORT);
        assert_eq!(high.preview_fps, MAX_WEB_PREVIEW_FPS);
        assert_eq!(high.preview_max_width, MAX_WEB_PREVIEW_WIDTH);
        assert_eq!(high.preview_max_height, MAX_WEB_PREVIEW_HEIGHT);
        assert_eq!(high.preview_quality, MAX_WEB_PREVIEW_QUALITY);
        assert_eq!(high.max_viewers, MAX_WEB_VIEWERS);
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
        color_placement.locked = true;
        profile.scenes[0].placements.push(color_placement);
        profile.scenes.push(SceneConfig::new("scene-2", "Scene 2"));
        profile.scenes[1]
            .placements
            .push(SourcePlacement::new("src-1", &color_kind, 1920, 1080));
        let browser_kind = SourceKind::Browser {
            mode: BrowserMode::Url,
            url: "https://example.com".into(),
            path: String::new(),
            html: String::new(),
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
        let mic_kind = SourceKind::AudioInput {
            device: Some("alsa_input.usb".into()),
        };
        profile
            .sources
            .push(SourceConfig::new("src-mic", "Microphone", mic_kind.clone()));
        profile.scenes[0]
            .placements
            .push(SourcePlacement::new("src-mic", &mic_kind, 1920, 1080));
        profile.audio_channels.push(AudioChannelConfig::new(
            "mic".into(),
            "Microphone".into(),
            AudioChannelKind::AudioInput,
            None,
            Some("src-mic".into()),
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
        profile.ensure_browser_channel();
        let text = toml::to_string_pretty(&profile).unwrap();
        assert!(text.contains("[[sources]]"));
        assert!(text.contains("[[scenes.placements]]"));
        assert!(!text.contains("[[scenes.sources]]"));
        assert!(text.contains("locked = true"));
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
        assert!(!placement.locked);
        assert_eq!(placement.opacity, 1.0);
        assert_eq!(placement.scale_filter, ScaleFilter::Bilinear);
        assert_eq!(placement.crop_left, 0.0);
        assert!(!placement.flip_horizontal);
        assert!(!placement.flip_vertical);
        assert_eq!(placement.rotation, 0.0);
        assert_eq!(placement.bounds_mode, BoundsMode::Auto);
        assert_eq!(placement.bounds_align_x, HorizontalAlign::Center);
        assert_eq!(placement.bounds_align_y, VerticalAlign::Center);
        assert!(!placement.crop_to_bounds);
        assert!(!placement.fill_enabled);
        assert_eq!(placement.fill_color, "#000000");
        assert!(!placement.stroke_enabled);
        assert_eq!(placement.stroke_color, "#000000");
        assert_eq!(placement.stroke_width, 4.0);
        assert_eq!(placement.stroke_align, StrokeAlign::Inside);
        assert_eq!(placement.corner_radius, 0.0);
        assert!(!placement.drop_shadow_enabled);
        assert_eq!(placement.drop_shadow_color, "#00000080");
        assert_eq!(placement.drop_shadow_offset_x, 0.0);
        assert_eq!(placement.drop_shadow_offset_y, 4.0);
        assert_eq!(placement.drop_shadow_blur, 12.0);
        assert!(placement.shadows.is_empty());
        assert!(placement.filters.is_empty());
    }

    #[test]
    fn placement_flip_keeps_crop_and_alignment_and_roundtrips() {
        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert!(!parsed.flip_horizontal);
        assert!(!parsed.flip_vertical);

        let kind = SourceKind::Image {
            path: String::new(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        placement.crop_left = 10.0;
        placement.crop_top = 4.0;
        placement.crop_right = 30.0;
        placement.crop_bottom = 8.0;
        placement.bounds_mode = BoundsMode::FillHeight;
        placement.bounds_w = 640.0;
        placement.bounds_h = 360.0;
        placement.bounds_align_x = HorizontalAlign::Left;
        placement.bounds_align_y = VerticalAlign::Top;
        placement.crop_to_bounds = true;
        placement.toggle_flip_horizontal();
        assert!(placement.flip_horizontal);
        assert_eq!((placement.crop_left, placement.crop_right), (10.0, 30.0));
        assert_eq!((placement.crop_top, placement.crop_bottom), (4.0, 8.0));
        assert_eq!(placement.bounds_mode, BoundsMode::FillHeight);
        assert_eq!(placement.bounds_align_x, HorizontalAlign::Left);
        assert_eq!(placement.bounds_align_y, VerticalAlign::Top);
        assert!(placement.crop_to_bounds);
        placement.toggle_flip_vertical();
        assert!(placement.flip_vertical);
        assert_eq!((placement.crop_left, placement.crop_right), (10.0, 30.0));
        assert_eq!((placement.crop_top, placement.crop_bottom), (4.0, 8.0));
        assert_eq!(placement.bounds_align_x, HorizontalAlign::Left);
        assert_eq!(placement.bounds_align_y, VerticalAlign::Top);
        placement.toggle_flip_horizontal();
        placement.toggle_flip_vertical();
        assert!(!placement.flip_horizontal);
        assert!(!placement.flip_vertical);
        assert_eq!((placement.crop_left, placement.crop_right), (10.0, 30.0));
        assert_eq!((placement.crop_top, placement.crop_bottom), (4.0, 8.0));
        assert_eq!(placement.bounds_align_x, HorizontalAlign::Left);
        assert_eq!(placement.bounds_align_y, VerticalAlign::Top);

        placement.flip_horizontal = true;
        placement.flip_vertical = true;
        let text = toml::to_string(&placement).unwrap();
        assert!(text.contains("flip_horizontal = true"));
        assert!(text.contains("flip_vertical = true"));
        let roundtrip: SourcePlacement = toml::from_str(&text).unwrap();
        assert_eq!(roundtrip, placement);

        let mut profile = Profile::default();
        profile
            .sources
            .push(SourceConfig::new("src-1", "Image", kind));
        profile.scenes[0].placements.push(placement);
        let profile_text = toml::to_string_pretty(&profile).unwrap();
        assert!(profile_text.contains("flip_horizontal = true"));
        assert!(profile_text.contains("flip_vertical = true"));
        let profile_roundtrip: Profile = toml::from_str(&profile_text).unwrap();
        assert_eq!(
            profile_roundtrip.scenes[0].placements[0],
            profile.scenes[0].placements[0]
        );
    }

    #[test]
    fn placement_rotation_defaults_quantizes_and_roundtrips() {
        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert_eq!(parsed.rotation, 0.0);

        let kind = SourceKind::Image {
            path: String::new(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        placement.rotation = 12.346;
        let mut profile = Profile::default();
        profile
            .sources
            .push(SourceConfig::new("src-1", "Image", kind.clone()));
        profile.scenes[0].placements.push(placement);
        profile.normalize();
        let normalized = profile.scenes[0].placements[0].rotation;
        assert!(
            (normalized - 12.35).abs() < 1e-4,
            "expected 12.35, got {normalized}"
        );

        let text = toml::to_string(&profile).unwrap();
        assert!(text.contains("rotation = 12.35"), "{text}");
        let roundtrip: Profile = toml::from_str(&text).unwrap();
        assert_eq!(
            roundtrip.scenes[0].placements[0].rotation,
            profile.scenes[0].placements[0].rotation
        );

        profile.scenes[0].placements[0].rotation = f32::NAN;
        profile.normalize();
        assert_eq!(profile.scenes[0].placements[0].rotation, 0.0);
        profile.scenes[0].placements[0].rotation = 181.0;
        profile.normalize();
        assert_eq!(profile.scenes[0].placements[0].rotation, -179.0);
        profile.scenes[0].placements[0].rotation = -180.0;
        profile.normalize();
        assert_eq!(profile.scenes[0].placements[0].rotation, 180.0);

        let mut direct = SourcePlacement::new("src-1", &kind, 1920, 1080);
        direct.rotation = -45.5;
        let direct_text = toml::to_string(&direct).unwrap();
        assert!(direct_text.contains("rotation = -45.5"));
        let parsed: SourcePlacement = toml::from_str(&direct_text).unwrap();
        assert_eq!(parsed.rotation, -45.5);
    }

    #[test]
    fn placement_video_filters_serialize_defaults_and_roundtrip() {
        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert!(parsed.filters.is_empty());

        let partial = r##"
source_id = "src-1"

[[filters]]
type = "chroma_key"

[[filters]]
type = "color_correction"
brightness = 10.0
"##;
        let parsed: SourcePlacement = toml::from_str(partial).unwrap();
        assert_eq!(
            parsed.filters[0],
            VideoFilterConfig::ChromaKey {
                enabled: true,
                color: "#00ff00".into(),
                similarity: 40.0,
                smoothness: 10.0,
                spill: 0.0,
            }
        );
        assert_eq!(
            parsed.filters[1],
            VideoFilterConfig::ColorCorrection {
                enabled: true,
                brightness: 10.0,
                contrast: 0.0,
                saturation: 100.0,
                hue: 0.0,
                gamma: 1.0,
            }
        );

        let kind = SourceKind::SolidColor {
            color: "#112233".into(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        placement
            .filters
            .push(VideoFilterConfig::new_color_correction());
        placement.filters.push(VideoFilterConfig::new_chroma_key());
        placement.filters.push(VideoFilterConfig::new_blur());
        let text = toml::to_string(&placement).unwrap();
        assert!(text.contains("[[filters]]"));
        assert!(text.contains("type = \"color_correction\""));
        assert!(text.contains("type = \"chroma_key\""));
        assert!(text.contains("type = \"blur\""));
        let parsed: SourcePlacement = toml::from_str(&text).unwrap();
        assert_eq!(parsed, placement);

        let defaults = VideoFilterConfig::new_color_correction();
        assert!(defaults.is_enabled());
        assert_eq!(defaults.kind_name(), "Color Correction");
        assert_eq!(
            VideoFilterConfig::new_chroma_key().kind_name(),
            "Chroma Key"
        );
        assert_eq!(VideoFilterConfig::new_blur().kind_name(), "Blur");
    }

    #[test]
    fn video_filters_sanitize_bounds_and_colors_on_normalize() {
        let text = r##"
[[sources]]
id = "src-1"
name = "Color"
type = "solid_color"
color = "#112233"

[[scenes]]
id = "scene-1"
name = "Scene 1"

[[scenes.placements]]
source_id = "src-1"

[[scenes.placements.filters]]
type = "color_correction"
brightness = 500.0
contrast = -500.0
saturation = -10.0
hue = 999.0
gamma = 0.0

[[scenes.placements.filters]]
type = "chroma_key"
color = "#00FF00FF"
similarity = 999.0
smoothness = -5.0
spill = 1000.0

[[scenes.placements.filters]]
type = "blur"
radius = -4.0
"##;
        let profile: Profile = toml::from_str(text).unwrap();
        let filters = &profile.scenes[0].placements[0].filters;
        assert_eq!(
            filters[0],
            VideoFilterConfig::ColorCorrection {
                enabled: true,
                brightness: 100.0,
                contrast: -100.0,
                saturation: 0.0,
                hue: 180.0,
                gamma: 0.1,
            }
        );
        assert_eq!(
            filters[1],
            VideoFilterConfig::ChromaKey {
                enabled: true,
                color: "#00ff00".into(),
                similarity: 100.0,
                smoothness: 0.0,
                spill: 100.0,
            }
        );
        assert_eq!(
            filters[2],
            VideoFilterConfig::Blur {
                enabled: true,
                radius: 0.0,
            }
        );
    }

    #[test]
    fn camera_background_removal_defaults_roundtrip_clamp_and_profile_query() {
        let defaults = BackgroundRemovalConfig::default();
        assert!(!defaults.enabled);
        assert_eq!(defaults.model, BackgroundRemovalModel::MediaPipe);
        assert_eq!(defaults.feather, 20.0);
        assert_eq!(defaults.smoothing, 50.0);
        assert!(defaults.is_default());

        let text = r#"
[[sources]]
id = "cam-1"
name = "Camera"
type = "camera"
background_removal = { enabled = true, model = "modnet", feather = 999.0, smoothing = -50.0 }

[[scenes]]
id = "scene-1"
name = "Scene 1"

[[scenes.placements]]
source_id = "cam-1"
"#;
        let mut profile: Profile = toml::from_str(text).unwrap();
        let SourceKind::Camera {
            background_removal, ..
        } = &profile.sources[0].kind
        else {
            panic!("expected camera source");
        };
        assert_eq!(
            background_removal,
            &BackgroundRemovalConfig {
                enabled: true,
                model: BackgroundRemovalModel::ModNet,
                feather: 100.0,
                smoothing: 0.0,
            }
        );
        assert!(profile.uses_background_removal("cam-1"));
        assert!(!profile.uses_background_removal("other"));
        assert_eq!(
            profile
                .background_removal_config("cam-1")
                .map(|config| config.model),
            Some(BackgroundRemovalModel::ModNet)
        );

        let default_model = SourceConfig::new(
            "cam-2",
            "Camera",
            SourceKind::Camera {
                node_id: 0,
                node_name: String::new(),
                format: None,
                controls: BTreeMap::new(),
                background_removal: BackgroundRemovalConfig {
                    enabled: true,
                    ..BackgroundRemovalConfig::default()
                },
            },
        );
        let serialized = toml::to_string_pretty(&default_model).unwrap();
        assert!(serialized.contains("background_removal"));
        assert!(
            !serialized.contains("model"),
            "default model should be omitted: {serialized}"
        );
        let roundtrip: SourceConfig = toml::from_str(&serialized).unwrap();
        assert_eq!(roundtrip, default_model);

        if let SourceKind::Camera {
            background_removal, ..
        } = &mut profile.sources[0].kind
        {
            background_removal.enabled = false;
        }
        assert!(!profile.uses_background_removal("cam-1"));
        assert!(profile.background_removal_config("cam-1").is_none());
    }

    #[test]
    fn placement_backdrop_filters_serialize_defaults_and_roundtrip() {
        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert!(parsed.backdrop_filters.is_empty());

        let partial = r#"
source_id = "src-1"

[[backdrop_filters]]
type = "blur"

[[backdrop_filters]]
type = "color_correction"
brightness = 10.0
"#;
        let parsed: SourcePlacement = toml::from_str(partial).unwrap();
        assert_eq!(
            parsed.backdrop_filters[0],
            BackdropFilterConfig::Blur {
                enabled: true,
                radius: 10.0,
            }
        );
        assert_eq!(
            parsed.backdrop_filters[1],
            BackdropFilterConfig::ColorCorrection {
                enabled: true,
                brightness: 10.0,
                contrast: 0.0,
                saturation: 100.0,
                hue: 0.0,
                gamma: 1.0,
            }
        );

        let kind = SourceKind::SolidColor {
            color: "#112233".into(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        placement
            .backdrop_filters
            .push(BackdropFilterConfig::new_color_correction());
        placement
            .backdrop_filters
            .push(BackdropFilterConfig::new_blur());
        let text = toml::to_string(&placement).unwrap();
        assert!(text.contains("[[backdrop_filters]]"));
        assert!(text.contains("type = \"color_correction\""));
        assert!(text.contains("type = \"blur\""));
        let parsed: SourcePlacement = toml::from_str(&text).unwrap();
        assert_eq!(parsed, placement);

        let defaults = BackdropFilterConfig::new_color_correction();
        assert!(defaults.is_enabled());
        assert_eq!(defaults.kind_name(), "Color Correction");
        assert_eq!(BackdropFilterConfig::new_blur().kind_name(), "Blur");
    }

    #[test]
    fn backdrop_filters_sanitize_bounds_on_normalize() {
        let text = r##"
[[sources]]
id = "src-1"
name = "Color"
type = "solid_color"
color = "#112233"

[[scenes]]
id = "scene-1"
name = "Scene 1"

[[scenes.placements]]
source_id = "src-1"

[[scenes.placements.backdrop_filters]]
type = "color_correction"
brightness = 500.0
contrast = -500.0
saturation = -10.0
hue = 999.0
gamma = 0.0

[[scenes.placements.backdrop_filters]]
type = "blur"
radius = -4.0
"##;
        let profile: Profile = toml::from_str(text).unwrap();
        let filters = &profile.scenes[0].placements[0].backdrop_filters;
        assert_eq!(
            filters[0],
            BackdropFilterConfig::ColorCorrection {
                enabled: true,
                brightness: 100.0,
                contrast: -100.0,
                saturation: 0.0,
                hue: 180.0,
                gamma: 0.1,
            }
        );
        assert_eq!(
            filters[1],
            BackdropFilterConfig::Blur {
                enabled: true,
                radius: 0.0,
            }
        );
    }

    #[test]
    fn placement_shadows_serialize_defaults_and_roundtrip() {
        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert!(parsed.shadows.is_empty());

        let partial = "source_id = \"src-1\"\n[[shadows]]\ncolor = \"#112233\"\n";
        let parsed: SourcePlacement = toml::from_str(partial).unwrap();
        assert_eq!(parsed.shadows.len(), 1);
        assert_eq!(
            parsed.shadows[0],
            ShadowConfig {
                color: "#112233".into(),
                ..ShadowConfig::default()
            }
        );

        let kind = SourceKind::SolidColor {
            color: "#112233".into(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        placement.shadows.push(ShadowConfig::default());
        placement.shadows.push(ShadowConfig {
            enabled: false,
            kind: ShadowKind::Inner,
            color: "#01020340".into(),
            offset_x: -3.5,
            offset_y: 8.0,
            blur: 20.0,
            spread: -2.0,
        });
        let defaults = ShadowConfig::default();
        assert!(defaults.enabled);
        assert_eq!(defaults.kind, ShadowKind::Outer);
        assert_eq!(defaults.color, "#00000080");
        assert_eq!(defaults.offset_x, 0.0);
        assert_eq!(defaults.offset_y, 4.0);
        assert_eq!(defaults.blur, 12.0);
        assert_eq!(defaults.spread, 0.0);
        let text = toml::to_string(&placement).unwrap();
        let parsed: SourcePlacement = toml::from_str(&text).unwrap();
        assert_eq!(parsed, placement);
    }

    #[test]
    fn placement_drop_shadow_serializes_defaults_and_roundtrip() {
        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert!(!parsed.drop_shadow_enabled);
        assert_eq!(parsed.drop_shadow_color, "#00000080");
        assert_eq!(parsed.drop_shadow_offset_x, 0.0);
        assert_eq!(parsed.drop_shadow_offset_y, 4.0);
        assert_eq!(parsed.drop_shadow_blur, 12.0);

        let partial = r##"
source_id = "src-1"
drop_shadow_enabled = true
drop_shadow_color = "#112233"
"##;
        let parsed: SourcePlacement = toml::from_str(partial).unwrap();
        assert!(parsed.drop_shadow_enabled);
        assert_eq!(parsed.drop_shadow_color, "#112233");
        assert_eq!(parsed.drop_shadow_offset_x, 0.0);
        assert_eq!(parsed.drop_shadow_offset_y, 4.0);
        assert_eq!(parsed.drop_shadow_blur, 12.0);

        let kind = SourceKind::SolidColor {
            color: "#112233".into(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        placement.drop_shadow_enabled = true;
        placement.drop_shadow_color = "#01020340".into();
        placement.drop_shadow_offset_x = -3.5;
        placement.drop_shadow_offset_y = 8.0;
        placement.drop_shadow_blur = 20.0;
        let text = toml::to_string(&placement).unwrap();
        assert!(text.contains("drop_shadow_enabled = true"));
        assert!(text.contains("drop_shadow_color = \"#01020340\""));
        assert!(text.contains("drop_shadow_offset_x = -3.5"));
        assert!(text.contains("drop_shadow_offset_y = 8.0"));
        assert!(text.contains("drop_shadow_blur = 20.0"));
        let parsed: SourcePlacement = toml::from_str(&text).unwrap();
        assert_eq!(parsed, placement);

        let mut profile = Profile::default();
        profile
            .sources
            .push(SourceConfig::new("src-1", "Solid", kind.clone()));
        profile.scenes[0].placements.push(placement);
        let profile_text = toml::to_string(&profile).unwrap();
        let parsed: Profile = toml::from_str(&profile_text).unwrap();
        let parsed_placement = &parsed.scenes[0].placements[0];
        assert!(parsed_placement.drop_shadow_enabled);
        assert_eq!(parsed_placement.drop_shadow_color, "#01020340");
        assert_eq!(parsed_placement.drop_shadow_offset_x, -3.5);
        assert_eq!(parsed_placement.drop_shadow_offset_y, 8.0);
        assert_eq!(parsed_placement.drop_shadow_blur, 20.0);
    }

    #[test]
    fn placement_corner_radius_serializes_and_defaults_to_zero() {
        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert_eq!(parsed.corner_radius, 0.0);

        let kind = SourceKind::SolidColor {
            color: "#112233".into(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        placement.corner_radius = 24.5;
        let text = toml::to_string(&placement).unwrap();
        assert!(text.contains("corner_radius = 24.5"));
        let parsed: SourcePlacement = toml::from_str(&text).unwrap();
        assert_eq!(parsed, placement);
    }

    #[test]
    fn placement_without_locked_defaults_to_unlocked() {
        let text = r##"
[[sources]]
id = "src-1"
name = "Color"
type = "solid_color"
color = "#112233"

[[scenes]]
id = "scene-1"
name = "Scene 1"

[[scenes.placements]]
source_id = "src-1"
x = 10.0
y = 20.0
w = 640.0
h = 360.0
"##;
        let profile: Profile = toml::from_str(text).unwrap();
        assert_eq!(profile.scenes[0].placements.len(), 1);
        assert!(!profile.scenes[0].placements[0].locked);
        assert_eq!(
            profile.scenes[0].placements[0].scale_filter,
            ScaleFilter::Bilinear
        );
    }

    #[test]
    fn placement_scale_filter_serializes_and_defaults_to_bilinear() {
        let kind = SourceKind::SolidColor {
            color: "#112233".into(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        assert_eq!(placement.scale_filter, ScaleFilter::Bilinear);
        placement.scale_filter = ScaleFilter::Area;
        let text = toml::to_string(&placement).unwrap();
        assert!(text.contains("scale_filter = \"area\""));
        let parsed: SourcePlacement = toml::from_str(&text).unwrap();
        assert_eq!(parsed, placement);

        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert_eq!(parsed.scale_filter, ScaleFilter::Bilinear);
    }

    #[test]
    fn placement_fill_and_stroke_serialize_and_default() {
        let legacy = "source_id = \"src-1\"\n";
        let parsed: SourcePlacement = toml::from_str(legacy).unwrap();
        assert!(!parsed.fill_enabled);
        assert_eq!(parsed.fill_color, "#000000");
        assert!(!parsed.stroke_enabled);
        assert_eq!(parsed.stroke_color, "#000000");
        assert_eq!(parsed.stroke_width, 4.0);
        assert_eq!(parsed.stroke_align, StrokeAlign::Inside);

        let kind = SourceKind::SolidColor {
            color: "#112233".into(),
        };
        let mut placement = SourcePlacement::new("src-1", &kind, 1920, 1080);
        placement.fill_enabled = true;
        placement.fill_color = "#11223380".into();
        placement.stroke_enabled = true;
        placement.stroke_color = "#445566".into();
        placement.stroke_width = 12.5;
        placement.stroke_align = StrokeAlign::Outside;
        let text = toml::to_string(&placement).unwrap();
        assert!(text.contains("fill_enabled = true"));
        assert!(text.contains("fill_color = \"#11223380\""));
        assert!(text.contains("stroke_enabled = true"));
        assert!(text.contains("stroke_width = 12.5"));
        assert!(text.contains("stroke_align = \"outside\""));
        let parsed: SourcePlacement = toml::from_str(&text).unwrap();
        assert_eq!(parsed, placement);
    }

    #[test]
    fn profile_omits_fill_for_solid_color_and_discards_legacy_keys() {
        let legacy = r##"
[[sources]]
id = "src-solid"
name = "Solid"
type = "solid_color"
color = "#00ff00"

[[sources]]
id = "src-image"
name = "Image"
type = "image"
path = ""

[[scenes]]
id = "scene-1"
name = "Scene 1"

[[scenes.placements]]
source_id = "src-solid"
fill_enabled = true
fill_color = "#ff0000"
stroke_enabled = true
stroke_color = "#0000ff"

[[scenes.placements]]
source_id = "src-image"
fill_enabled = true
fill_color = "#00ff00"
"##;
        let profile: Profile = toml::from_str(legacy).unwrap();
        let scene = profile.scene("scene-1").unwrap();
        let solid = scene
            .placements
            .iter()
            .find(|p| p.source_id == "src-solid")
            .unwrap();
        assert!(!solid.fill_enabled);
        assert_eq!(solid.fill_color, "#000000");
        assert!(solid.stroke_enabled);
        assert_eq!(solid.stroke_color, "#0000ff");
        let image = scene
            .placements
            .iter()
            .find(|p| p.source_id == "src-image")
            .unwrap();
        assert!(image.fill_enabled);
        assert_eq!(image.fill_color, "#00ff00");

        let text = toml::to_string_pretty(&profile).unwrap();
        let value: toml::Value = toml::from_str(&text).unwrap();
        let scenes = value.get("scenes").and_then(|v| v.as_array()).unwrap();
        let placements = scenes[0]
            .get("placements")
            .and_then(|v| v.as_array())
            .unwrap();
        let solid_table = placements[0].as_table().unwrap();
        assert!(!solid_table.contains_key("fill_enabled"));
        assert!(!solid_table.contains_key("fill_color"));
        assert_eq!(solid_table["stroke_enabled"].as_bool(), Some(true));
        let image_table = placements[1].as_table().unwrap();
        assert_eq!(image_table["fill_enabled"].as_bool(), Some(true));
        assert_eq!(image_table["fill_color"].as_str(), Some("#00ff00"));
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
        assert!(!parsed.scenes[0].placements[0].locked);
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
    fn legacy_audio_channels_migrate_to_scene_audio_sources() {
        let legacy = r##"
canvas = { width = 1280, height = 720, fps = 30 }

[[scenes]]
id = "scene-1"
name = "Scene 1"

[[scenes]]
id = "scene-2"
name = "Scene 2"

[[audio_channels]]
id = "system-1"
name = "Speakers"
type = "system"
device = "alsa_output.speakers.monitor"
volume = 0.75
muted = true
monitor = true

[[audio_channels.filters]]
type = "noise_gate"
enabled = true
threshold_db = -35.0
attack_ms = 5.0
release_ms = 120.0

[[audio_channels]]
id = "mic-1"
name = "Mic"
type = "microphone"
volume = 1.25
"##;
        let parsed: Profile = toml::from_str(legacy).unwrap();
        assert_eq!(parsed.audio_channels.len(), 2);
        assert_eq!(parsed.sources.len(), 2);
        let system_id = parsed.audio_channels[0].source_id.clone().unwrap();
        let mic_id = parsed.audio_channels[1].source_id.clone().unwrap();
        assert_eq!(parsed.audio_channels[0].kind, AudioChannelKind::AudioOutput);
        assert_eq!(parsed.audio_channels[0].device, None);
        assert_eq!(parsed.audio_channels[0].name, "Speakers");
        assert_eq!(parsed.audio_channels[0].volume, 0.75);
        assert!(parsed.audio_channels[0].muted);
        assert!(parsed.audio_channels[0].monitor);
        assert_eq!(parsed.audio_channels[0].filters.len(), 1);
        assert_eq!(parsed.audio_channels[1].kind, AudioChannelKind::AudioInput);
        assert_eq!(parsed.audio_channels[1].device, None);
        assert_eq!(parsed.audio_channels[1].volume, 1.25);
        assert_eq!(
            parsed.source(&system_id).unwrap().kind,
            SourceKind::AudioOutput {
                device: Some("alsa_output.speakers.monitor".into())
            }
        );
        assert_eq!(
            parsed.source(&mic_id).unwrap().kind,
            SourceKind::AudioInput { device: None }
        );
        for scene in &parsed.scenes {
            for source_id in [&system_id, &mic_id] {
                let placement = scene
                    .placements
                    .iter()
                    .find(|placement| &placement.source_id == source_id)
                    .unwrap();
                assert!(placement.visible);
                assert_eq!((placement.w, placement.h), (0.0, 0.0));
            }
        }
        let saved = toml::to_string_pretty(&parsed).unwrap();
        assert!(saved.contains("type = \"audio_input\""));
        assert!(saved.contains("type = \"audio_output\""));
        assert!(saved.contains("type = \"audio_output\"\n"));
        let reparsed: Profile = toml::from_str(&saved).unwrap();
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn audio_source_without_channel_is_repaired_on_normalize() {
        let mut profile = Profile::default();
        let kind = SourceKind::AudioInput {
            device: Some("alsa_input.mic".into()),
        };
        profile
            .sources
            .push(SourceConfig::new("src-mic", "Mic", kind.clone()));
        profile.scenes[0]
            .placements
            .push(SourcePlacement::new("src-mic", &kind, 1920, 1080));
        profile.normalize();
        assert_eq!(profile.audio_channels.len(), 1);
        let channel = &profile.audio_channels[0];
        assert_eq!(channel.kind, AudioChannelKind::AudioInput);
        assert_eq!(channel.source_id.as_deref(), Some("src-mic"));
        assert_eq!(channel.name, "Mic");
        assert_eq!(channel.device, None);
    }

    #[test]
    fn browser_source_creates_browser_channel_on_normalize() {
        let mut profile = Profile::default();
        let kind = SourceKind::Browser {
            mode: BrowserMode::Url,
            url: "https://example.com".into(),
            path: String::new(),
            html: String::new(),
            css: String::new(),
            js: String::new(),
            transparent: false,
            muted: false,
            base_width: 1280,
            base_height: 720,
        };
        profile
            .sources
            .push(SourceConfig::new("src-browser", "Web", kind.clone()));
        profile.scenes[0]
            .placements
            .push(SourcePlacement::new("src-browser", &kind, 1920, 1080));
        profile.normalize();
        assert_eq!(profile.audio_channels.len(), 1);
        let channel = &profile.audio_channels[0];
        assert_eq!(channel.id, "browser");
        assert_eq!(channel.kind, AudioChannelKind::Browser);
        assert_eq!(channel.name, "Browser");
        assert_eq!(channel.device.as_deref(), Some("camerino_browser.monitor"));
        assert_eq!(channel.source_id, None);
    }

    #[test]
    fn normalize_keeps_first_browser_channel_and_drops_duplicates() {
        let mut profile = Profile::default();
        let mut first = AudioChannelConfig::new(
            "browser-custom".into(),
            "Browser".to_string(),
            AudioChannelKind::Browser,
            Some("camerino_browser.monitor".to_string()),
            None,
        );
        first.volume = 0.4;
        let duplicate = AudioChannelConfig::new(
            "audio-dup".into(),
            "Browser 2".to_string(),
            AudioChannelKind::Browser,
            Some("camerino_browser.monitor".to_string()),
            None,
        );
        profile.audio_channels.push(first);
        profile.audio_channels.push(duplicate);
        profile.normalize();
        assert_eq!(profile.audio_channels.len(), 1);
        assert_eq!(profile.audio_channels[0].id, "browser-custom");
        assert_eq!(profile.audio_channels[0].volume, 0.4);
    }

    #[test]
    fn normalize_keeps_browser_channel_without_browser_sources() {
        let mut profile = Profile::default();
        profile.audio_channels.push(AudioChannelConfig::new(
            "browser".into(),
            "Browser".to_string(),
            AudioChannelKind::Browser,
            Some("camerino_browser.monitor".to_string()),
            None,
        ));
        profile.normalize();
        assert_eq!(profile.audio_channels.len(), 1);
        assert_eq!(profile.audio_channels[0].kind, AudioChannelKind::Browser);
    }

    #[test]
    fn legacy_browser_source_without_mode_defaults_to_url() {
        let kind: SourceKind = toml::from_str(
            r#"
type = "browser"
url = "https://example.com"
"#,
        )
        .unwrap();
        match kind {
            SourceKind::Browser {
                mode,
                url,
                path,
                html,
                ..
            } => {
                assert_eq!(mode, BrowserMode::Url);
                assert_eq!(url, "https://example.com");
                assert!(path.is_empty());
                assert!(html.is_empty());
            }
            _ => panic!("expected browser source"),
        }
    }

    #[test]
    fn browser_modes_roundtrip_with_inactive_fields_preserved() {
        let kind = SourceKind::Browser {
            mode: BrowserMode::Html,
            url: "https://example.com".into(),
            path: "/tmp/page.html".into(),
            html: "<h1>Hello</h1>".into(),
            css: "body {}".into(),
            js: "console.log(1)".into(),
            transparent: true,
            muted: true,
            base_width: 640,
            base_height: 360,
        };
        let text = toml::to_string(&kind).unwrap();
        let parsed: SourceKind = toml::from_str(&text).unwrap();
        assert_eq!(parsed, kind);
        assert!(text.contains("mode = \"html\""));
    }

    #[test]
    fn browser_channel_id_avoids_existing_channel_collision() {
        let mut profile = Profile::default();
        let kind = SourceKind::Browser {
            mode: BrowserMode::Url,
            url: "https://example.com".into(),
            path: String::new(),
            html: String::new(),
            css: String::new(),
            js: String::new(),
            transparent: false,
            muted: false,
            base_width: 1280,
            base_height: 720,
        };
        profile
            .sources
            .push(SourceConfig::new("src-browser", "Web", kind.clone()));
        profile.scenes[0]
            .placements
            .push(SourcePlacement::new("src-browser", &kind, 1920, 1080));
        profile.audio_channels.push(AudioChannelConfig::new(
            "browser".into(),
            "Other".to_string(),
            AudioChannelKind::Media,
            None,
            None,
        ));
        profile.normalize();
        assert_eq!(profile.audio_channels.len(), 2);
        let browser = profile
            .audio_channels
            .iter()
            .find(|c| c.kind == AudioChannelKind::Browser)
            .unwrap();
        assert_eq!(browser.id, "browser-2");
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
    fn legacy_master_volume_and_mute_keys_are_ignored() {
        let legacy = r#"
master_volume = 0.25
master_muted = true
"#;
        let profile: Profile = toml::from_str(legacy).unwrap();
        let text = toml::to_string_pretty(&profile).unwrap();
        assert!(!text.contains("master_volume"));
        assert!(!text.contains("master_muted"));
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
}
