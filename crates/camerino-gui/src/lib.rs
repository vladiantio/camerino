mod browser;
mod camera;
mod dialogs;
mod editing;
mod inspector;
mod lists;
mod preview;
mod preview_snap;

pub use browser::tick_browser;
use browser::*;
use camera::*;
use dialogs::*;
use editing::*;
use inspector::*;
use lists::*;
use preview::*;
pub use preview::{sync_preview_frame_clock, tick_ui};

use crate::preview_snap::{PreviewRect, SnappedPreview};
use camerino_capture::v4l2 as camera_v4l2;
use camerino_engine::{ExportedPreview, PreviewExportError};
use camerino_host::app::{
    default_duplicate_scene_name, default_new_scene_name, outputs_active, request_remove_scene,
    request_remove_source, unique_source_name, validate_scene_name, App, PendingConfirmAction,
};
use camerino_host::gui_bridge::GuiBridge;
use camerino_host::ipc::Response;
use camerino_host::secrets;
use camerino_model::bounds;
use camerino_model::config::{
    self, lookahead_bounds, max_b_frames, AudioChannelKind, BackdropFilterConfig,
    BackgroundRemovalConfig, BackgroundRemovalModel, BoundsMode, BrowserMode, CameraFormat,
    ColorRange, ColorSpace, EncoderAq, EncoderCodec, EncoderConfig, EncoderMultipass,
    EncoderOutput, EncoderPreset, EncoderProfile, EncoderTune, FilterConfig, GlobalConfig,
    HorizontalAlign, ScaleFilter, ShadowConfig, ShadowKind, SourceKind, SourcePlacement,
    StrokeAlign, VerticalAlign, VideoFilterConfig, WindowClose, MAX_X264_THREADS,
};
use camerino_model::snapping::ResizeHandle;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct PendingConfirm {
    id: u64,
    dialog: adw::AlertDialog,
    reply: Option<SyncSender<Response>>,
    action: PendingConfirmAction,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    static APPLICATION: RefCell<Option<adw::Application>> = const { RefCell::new(None) };
    static MAIN_LOOP: RefCell<Option<glib::MainLoop>> = const { RefCell::new(None) };
    static PENDING_CONFIRM: RefCell<Option<PendingConfirm>> = const { RefCell::new(None) };
    static NEXT_CONFIRM_ID: Cell<u64> = const { Cell::new(1) };
}

fn take_ui() -> Option<Ui> {
    UI.with(|cell| cell.borrow_mut().take())
}

fn put_ui(ui: Ui) {
    UI.with(|cell| *cell.borrow_mut() = Some(ui));
}

fn ui_window() -> Option<adw::ApplicationWindow> {
    UI.with(|cell| cell.borrow().as_ref().map(|ui| ui.window.clone()))
}

fn ui_toast_overlay() -> Option<adw::ToastOverlay> {
    UI.with(|cell| cell.borrow().as_ref().map(|ui| ui.toast_overlay.clone()))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DragMode {
    None,
    Move,
    Resize(ResizeHandle),
    Rotate,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CanvasHandle {
    Resize(ResizeHandle),
    Rotate,
}

#[derive(Clone, Copy, Debug)]
struct DragModifiers {
    ctrl: bool,
    shift: bool,
    finalize: bool,
}

/// Pointer movement in screen pixels required before a press becomes a drag.
const DRAG_START_DISTANCE_PX: f64 = 4.0;
/// Transform handle square size in screen pixels.
const HANDLE_SIZE_PX: f64 = 8.0;
/// Maximum pointer distance in screen pixels from a handle center to grab it.
const HANDLE_HIT_RADIUS_PX: f64 = 10.0;
/// Rotate handle circle radius in screen pixels.
const ROTATE_HANDLE_RADIUS_PX: f64 = 5.0;
/// Gap between the top edge midpoint and the rotate handle center.
const ROTATE_HANDLE_GAP_PX: f64 = 24.0;
/// Rotation snap increment in degrees while Shift is held.
const ROTATION_SNAP_DEGREES: f32 = 15.0;

struct DragState {
    active: bool,
    dragging: bool,
    mode: DragMode,
    source_id: Option<String>,
    start_widget: (f64, f64),
    start_canvas: (f32, f32),
    orig: (f32, f32, f32, f32),
    orig_rotation: f32,
    start_angle: f32,
    last_canvas: (f32, f32),
    last_ctrl: bool,
    last_shift: bool,
    guides: camerino_model::snapping::SnapGuides,
    hover_handle: Option<CanvasHandle>,
    cursor: Option<&'static str>,
}

impl Default for DragState {
    fn default() -> Self {
        Self {
            active: false,
            dragging: false,
            mode: DragMode::None,
            source_id: None,
            start_widget: (0.0, 0.0),
            start_canvas: (0.0, 0.0),
            orig: (0.0, 0.0, 0.0, 0.0),
            orig_rotation: 0.0,
            start_angle: 0.0,
            last_canvas: (0.0, 0.0),
            last_ctrl: false,
            last_shift: false,
            guides: camerino_model::snapping::SnapGuides::default(),
            hover_handle: None,
            cursor: None,
        }
    }
}

struct StatusIndicator {
    root: gtk4::Box,
    icon: gtk4::Image,
    label: gtk4::Label,
}

impl StatusIndicator {
    fn new(icon_name: &str, state_class: Option<&str>, dim: bool) -> Self {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        root.set_valign(gtk4::Align::Center);
        let icon = gtk4::Image::from_icon_name(icon_name);
        icon.set_pixel_size(14);
        if let Some(class) = state_class {
            icon.add_css_class("status-icon");
            icon.add_css_class(class);
        }
        if dim {
            icon.add_css_class("dim-label");
        }
        let label = gtk4::Label::new(None);
        label.set_xalign(0.0);
        if dim {
            label.add_css_class("dim-label");
        }
        root.append(&icon);
        root.append(&label);
        Self { root, icon, label }
    }

    fn set_icon(&self, name: &str) {
        if self.icon.icon_name().as_deref() != Some(name) {
            self.icon.set_icon_name(Some(name));
        }
    }

    fn set_text(&self, text: &str) {
        if self.label.text() != text {
            self.label.set_text(text);
        }
    }

    fn set_visible(&self, visible: bool) {
        self.root.set_visible(visible);
    }

    fn max_text_width(&self, candidates: &[&str]) -> i32 {
        let original = self.label.text();
        let mut max_width = 0;
        for text in candidates {
            self.label.set_text(text);
            let (_, natural, _, _) = self.label.measure(gtk4::Orientation::Horizontal, -1);
            max_width = max_width.max(natural);
        }
        self.label.set_text(&original);
        max_width
    }

    fn fix_label_width(&self, candidates: &[&str]) -> i32 {
        let width = self.max_text_width(candidates) + 2;
        self.label.set_size_request(width, -1);
        self.label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        width
    }
}

pub struct Ui {
    pub window: adw::ApplicationWindow,
    record_button: gtk4::Button,
    pause_button: gtk4::Button,
    stream_button: gtk4::Button,
    status_idle: StatusIndicator,
    status_recording: StatusIndicator,
    status_streaming: StatusIndicator,
    pending_status: gtk4::Label,
    primary_status_slot: gtk4::Box,
    metric_fps: StatusIndicator,
    metric_gpu: StatusIndicator,
    metric_vram: StatusIndicator,
    metric_cpu: StatusIndicator,
    metric_ram: StatusIndicator,
    profile_label: gtk4::Label,
    studio_toggle: gtk4::ToggleButton,
    preview_toggle: gtk4::ToggleButton,
    undo_button: gtk4::Button,
    redo_button: gtk4::Button,
    scenes_list: gtk4::ListBox,
    sources_list: gtk4::ListBox,
    scene_ids: Rc<RefCell<Vec<String>>>,
    source_ids: Rc<RefCell<Vec<String>>>,
    preview_picture: gtk4::Picture,
    program_picture: gtk4::Picture,
    preview_snapped: SnappedPreview,
    program_snapped: SnappedPreview,
    preview_backdrop: gtk4::Box,
    preview_disabled_controls: gtk4::Box,
    program_backdrop: gtk4::Box,
    program_disabled_controls: gtk4::Box,
    program_pane: gtk4::Box,
    preview_title: gtk4::Label,
    program_title: gtk4::Label,
    editor_overlay: gtk4::DrawingArea,
    cut_button: gtk4::Button,
    transition_button: gtk4::Button,
    transition_dropdown: gtk4::DropDown,
    duration_spin: gtk4::SpinButton,
    stinger_button: gtk4::Button,
    inspector_box: gtk4::Box,
    mixer_box: gtk4::Box,
    mixer_output_box: gtk4::Box,
    mixer_vus: Rc<RefCell<HashMap<String, Rc<Cell<f32>>>>>,
    pub toast_overlay: adw::ToastOverlay,
    syncing_lists: Rc<Cell<bool>>,
    syncing_toggle: Rc<Cell<bool>>,
    syncing_preview_toggle: Rc<Cell<bool>>,
    syncing_transition: Rc<Cell<bool>>,
    preview_tick_id: Option<gtk4::TickCallbackId>,
    preview_busy_retry: bool,
    program_busy_retry: bool,
    pending_preview_texture: Option<gtk4::gdk::Texture>,
    pending_program_texture: Option<gtk4::gdk::Texture>,
    dmabuf_formats: Option<gtk4::gdk::DmabufFormats>,
    drag_state: Rc<RefCell<DragState>>,
    inspector_status: Rc<RefCell<Option<(String, gtk4::Label)>>>,
    inspector_background_status: Rc<RefCell<Option<(String, gtk4::Label)>>>,
    last_rev: u64,
    last_preview_scene: String,
    last_program_scene: String,
    last_editor_scene: String,
    last_editor_scene_sources: Vec<String>,
    last_selected_source: Option<String>,
    last_selected_channel: Option<String>,
    last_mixer_signature: Vec<(String, bool, String)>,
    last_studio: bool,
    last_preview_enabled: bool,
    last_transition_active: bool,
    last_pending_scene: Option<String>,
    dmabuf_disabled: bool,
    dmabuf_warned: bool,
    last_meter_tick: Instant,
    last_metrics_tick: Instant,
    last_stream_icon_class: &'static str,
    last_primary_status_mode: &'static str,
    last_outputs_active: bool,
    metrics_active: bool,
    fps_measured: f64,
    cpu_percent: Option<f64>,
    ram_mb: Option<u64>,
    system_monitor: camerino_host::metrics::SystemMonitor,
    gpu_monitor: camerino_host::metrics::GpuMonitor,
}

const TRANSITION_NAMES: [&str; 8] = [
    "Cut",
    "Fade",
    "Slide Left",
    "Slide Right",
    "Slide Up",
    "Slide Down",
    "Random",
    "Stinger",
];
const TRANSITION_IDS: [&str; 8] = [
    "cut",
    "fade",
    "slide_left",
    "slide_right",
    "slide_up",
    "slide_down",
    "random",
    "stinger",
];
const BOUNDS_MODE_NAMES: [&str; 7] = [
    "Auto",
    "Stretch",
    "Fit",
    "Cover",
    "Fill Width",
    "Fill Height",
    "Maximum size only",
];
const BOUNDS_MODES: [BoundsMode; 7] = [
    BoundsMode::Auto,
    BoundsMode::Stretch,
    BoundsMode::Fit,
    BoundsMode::Cover,
    BoundsMode::FillWidth,
    BoundsMode::FillHeight,
    BoundsMode::MaxOnly,
];
const BOUNDS_ALIGN_GLYPHS: [[&str; 3]; 3] = [["↖", "↑", "↗"], ["←", "•", "→"], ["↙", "↓", "↘"]];
const BOUNDS_ALIGN_TIPS: [[&str; 3]; 3] = [
    ["Top left", "Top center", "Top right"],
    ["Center left", "Center", "Center right"],
    ["Bottom left", "Bottom center", "Bottom right"],
];

fn bounds_align_indices(x: HorizontalAlign, y: VerticalAlign) -> (usize, usize) {
    let col = match x {
        HorizontalAlign::Left => 0,
        HorizontalAlign::Center => 1,
        HorizontalAlign::Right => 2,
    };
    let row = match y {
        VerticalAlign::Top => 0,
        VerticalAlign::Center => 1,
        VerticalAlign::Bottom => 2,
    };
    (row, col)
}

fn bounds_align_from_indices(row: usize, col: usize) -> (HorizontalAlign, VerticalAlign) {
    let x = match col {
        0 => HorizontalAlign::Left,
        1 => HorizontalAlign::Center,
        _ => HorizontalAlign::Right,
    };
    let y = match row {
        0 => VerticalAlign::Top,
        1 => VerticalAlign::Center,
        _ => VerticalAlign::Bottom,
    };
    (x, y)
}

fn toast(overlay: &adw::ToastOverlay, msg: &str) {
    overlay.add_toast(adw::Toast::new(msg));
}

fn update_preview_toggle(toggle: &gtk4::ToggleButton, enabled: bool) {
    toggle.set_active(enabled);
    toggle.set_icon_name(if enabled {
        "view-reveal-symbolic"
    } else {
        "view-conceal-symbolic"
    });
    toggle.set_tooltip_text(Some(if enabled {
        "Disable Canvas preview"
    } else {
        "Enable Canvas preview"
    }));
}

fn set_preview_enabled(app_rc: &Rc<RefCell<App>>, enabled: bool) -> Result<(), String> {
    let global_copy = {
        let mut app = app_rc.borrow_mut();
        app.global.preview.enabled = enabled;
        let preview_cfg = app.global.preview.clamped();
        app.global.preview = preview_cfg.clone();
        app.engine.set_preview_config(&preview_cfg);
        app.global.clone()
    };
    config::save_global(&global_copy)
}

fn preview_disabled_backdrop() -> gtk4::Box {
    let backdrop = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    backdrop.add_css_class("preview-disabled-backdrop");
    backdrop.set_hexpand(true);
    backdrop.set_vexpand(true);
    backdrop
}

fn build_preview_disabled_controls(
    app_rc: &Rc<RefCell<App>>,
    overlay: &adw::ToastOverlay,
) -> gtk4::Box {
    let controls = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    controls.set_halign(gtk4::Align::Center);
    controls.set_valign(gtk4::Align::Center);
    let label = gtk4::Label::new(Some("Preview disabled"));
    label.add_css_class("dim-label");
    let button = gtk4::Button::with_label("Enable preview");
    controls.append(&label);
    controls.append(&button);
    {
        let app_rc = app_rc.clone();
        let overlay = overlay.clone();
        button.connect_clicked(move |_| {
            if let Err(e) = set_preview_enabled(&app_rc, true) {
                toast(&overlay, &format!("Failed to save global config: {e}"));
            }
        });
    }
    controls
}

fn apply_preview_enabled_ui(ui: &Ui, enabled: bool) {
    let disabled = !enabled;
    ui.preview_backdrop.set_visible(disabled);
    ui.preview_disabled_controls.set_visible(disabled);
    ui.program_backdrop.set_visible(disabled);
    ui.program_disabled_controls.set_visible(disabled);
    if disabled {
        ui.preview_picture
            .set_paintable(None::<&gtk4::gdk::Texture>);
        ui.program_picture
            .set_paintable(None::<&gtk4::gdk::Texture>);
        ui.editor_overlay.queue_draw();
    }
}

/// Closes the current coalescing burst when a widget loses keyboard focus.
fn break_coalesce_on_focus_leave(widget: &impl IsA<gtk4::Widget>, app_rc: &Rc<RefCell<App>>) {
    let focus = gtk4::EventControllerFocus::new();
    let app_rc = app_rc.clone();
    focus.connect_leave(move |_| {
        // Hiding the window unmaps the focused widget and emits focus-leave while
        // the caller already holds a mutable borrow of App.
        if let Ok(mut app) = app_rc.try_borrow_mut() {
            app.history.break_coalesce();
        }
    });
    widget.add_controller(focus);
}

fn scene_name_in(
    snapshot: &camerino_model::history::UndoableProfile,
    scene_id: &str,
) -> Option<String> {
    snapshot
        .scenes
        .iter()
        .find(|scene| scene.id == scene_id)
        .map(|scene| scene.name.clone())
}

fn perform_history(app_rc: &Rc<RefCell<App>>, undo: bool) {
    let (step, editor_scene_before) = {
        let mut app = app_rc.borrow_mut();
        let editor_before = app.editor_scene_id();
        let step = if undo { app.undo() } else { app.redo() };
        (step, editor_before)
    };
    let Some(step) = step else {
        return;
    };
    let focus = camerino_model::history::diff_focus(&step.before, &step.after);
    let verb = if undo { "Undone" } else { "Redone" };
    let mut toast_msg: Option<String> = None;
    {
        let mut app = app_rc.borrow_mut();
        let studio = app.profile.studio_mode;

        if let Some(channel_id) = focus.channel_id.as_ref() {
            if app
                .profile
                .audio_channels
                .iter()
                .any(|channel| &channel.id == channel_id)
            {
                app.selected_audio_channel = Some(channel_id.clone());
            }
        }
        if let Some(selected) = app.selected_audio_channel.clone() {
            if !app
                .profile
                .audio_channels
                .iter()
                .any(|channel| channel.id == selected)
            {
                app.selected_audio_channel = None;
            }
        }

        let current_editor = app.editor_scene_id();
        let target_scene = if focus.scenes.contains(&current_editor) {
            Some(current_editor.clone())
        } else {
            focus
                .scenes
                .iter()
                .find(|scene_id| app.profile.scene(scene_id).is_some())
                .cloned()
        };
        if studio {
            if let Some(scene_id) = target_scene {
                if app.engine.preview_scene_id != scene_id {
                    let _ = app.engine.select_scene_preview(&scene_id);
                }
            }
        } else if !focus.scenes.is_empty()
            && !focus.scenes.contains(&current_editor)
            && !focus.scenes.contains(&editor_scene_before)
        {
            let scene_id = &focus.scenes[0];
            let scene_name = scene_name_in(&step.after, scene_id)
                .or_else(|| scene_name_in(&step.before, scene_id))
                .unwrap_or_else(|| scene_id.clone());
            toast_msg = Some(format!("{verb} {} in {scene_name}", step.label));
        }

        let editor_now = app.editor_scene_id();
        if let Some(source_id) = focus.source_id.as_ref() {
            if focus.scenes.contains(&editor_now)
                && app.profile.source(source_id).is_some()
                && app.profile.scene_has_source(&editor_now, source_id)
            {
                app.selected_source_id = Some(source_id.clone());
            }
        }
        if let Some(selected) = app.selected_source_id.clone() {
            if app.profile.source(&selected).is_none()
                || !app.profile.scene_has_source(&editor_now, &selected)
            {
                app.selected_source_id = None;
            }
        }
        app.history.break_coalesce();
    }
    if let Some(msg) = toast_msg {
        if let Some(overlay) = ui_toast_overlay() {
            toast(&overlay, &msg);
        }
    }
}

fn clear_box(box_: &gtk4::Box) {
    while let Some(child) = box_.first_child() {
        box_.remove(&child);
    }
}

fn parent_window(_app_rc: &Rc<RefCell<App>>) -> Option<adw::ApplicationWindow> {
    ui_window()
}

fn choose_file<F: Fn(PathBuf) + 'static>(app_rc: &Rc<RefCell<App>>, title: &str, cb: F) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let dialog = gtk4::FileDialog::builder().title(title).modal(true).build();
    dialog.open(Some(&parent), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                cb(path);
            }
        }
    });
}

fn choose_html_file<F: Fn(PathBuf) + 'static>(app_rc: &Rc<RefCell<App>>, title: &str, cb: F) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("HTML files"));
    filter.add_suffix("html");
    filter.add_suffix("htm");
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    let dialog = gtk4::FileDialog::builder()
        .title(title)
        .modal(true)
        .filters(&filters)
        .build();
    dialog.open(Some(&parent), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                cb(path);
            }
        }
    });
}

fn choose_folder<F: Fn(PathBuf) + 'static>(
    app_rc: &Rc<RefCell<App>>,
    title: &str,
    initial: Option<PathBuf>,
    cb: F,
) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let dialog = gtk4::FileDialog::builder().title(title).modal(true).build();
    if let Some(folder) = initial {
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
    }
    dialog.select_folder(Some(&parent), None::<&gio::Cancellable>, move |res| {
        if let Ok(folder) = res {
            if let Some(path) = folder.path() {
                cb(path);
            }
        }
    });
}

fn nearest_existing_dir(mut path: PathBuf) -> Option<PathBuf> {
    loop {
        if path.is_dir() {
            return Some(path);
        }
        if !path.pop() {
            return None;
        }
    }
}

fn prompt_text<F: Fn(String) + 'static>(
    app_rc: &Rc<RefCell<App>>,
    title: &str,
    initial: &str,
    cb: F,
) {
    prompt_text_validated(app_rc, title, initial, |text| Ok(text.to_string()), cb);
}

fn prompt_text_validated<V, F>(
    app_rc: &Rc<RefCell<App>>,
    title: &str,
    initial: &str,
    validate: V,
    cb: F,
) where
    V: Fn(&str) -> Result<String, String> + 'static,
    F: Fn(String) + 'static,
{
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let window = gtk4::Window::builder()
        .title(title)
        .transient_for(&parent)
        .modal(true)
        .default_width(360)
        .resizable(false)
        .build();
    let bx = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    bx.set_margin_top(14);
    bx.set_margin_bottom(14);
    bx.set_margin_start(14);
    bx.set_margin_end(14);
    let entry = gtk4::Entry::new();
    entry.set_text(initial);
    entry.set_activates_default(true);
    let error = gtk4::Label::new(None);
    error.set_xalign(0.0);
    error.set_wrap(true);
    error.add_css_class("field-error");
    error.set_visible(false);
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.set_halign(gtk4::Align::End);
    let cancel = gtk4::Button::with_label("Cancel");
    let ok = gtk4::Button::with_label("OK");
    ok.add_css_class("suggested-action");
    buttons.append(&cancel);
    buttons.append(&ok);
    bx.append(&entry);
    bx.append(&error);
    bx.append(&buttons);
    window.set_child(Some(&bx));
    {
        let error = error.clone();
        entry.connect_changed(move |_| {
            error.set_text("");
            error.set_visible(false);
        });
    }
    let validate = Rc::new(validate);
    let cb = Rc::new(cb);
    let finish: Rc<dyn Fn()> = {
        let window = window.clone();
        let entry = entry.clone();
        let error = error.clone();
        let validate = validate.clone();
        let cb = cb.clone();
        Rc::new(move || {
            let text = entry.text().to_string();
            match validate(&text) {
                Ok(normalized) => {
                    window.close();
                    cb(normalized);
                }
                Err(message) => {
                    error.set_text(&message);
                    error.set_visible(true);
                }
            }
        })
    };
    {
        let finish = finish.clone();
        ok.connect_clicked(move |_| finish());
    }
    {
        let finish = finish.clone();
        entry.connect_activate(move |_| finish());
    }
    {
        let window = window.clone();
        cancel.connect_clicked(move |_| window.close());
    }
    window.present();
    entry.grab_focus();
    entry.select_region(0, -1);
}

pub fn build_ui(app_rc: &Rc<RefCell<App>>) -> Ui {
    let (
        initial_studio,
        profile_name,
        initial_preview_enabled,
        initial_canvas_fps,
        initial_canvas_width,
        initial_canvas_height,
        initial_show_stinger,
    ) = {
        let app = app_rc.borrow();
        (
            app.profile.studio_mode,
            app.profile_name.clone(),
            app.global.preview.enabled,
            app.profile.canvas.fps.max(1) as f64,
            app.profile.canvas.width.max(1),
            app.profile.canvas.height.max(1),
            matches!(
                app.profile.transitions.selected.as_str(),
                "stinger" | "random"
            ),
        )
    };
    let application = APPLICATION
        .with(|cell| cell.borrow().clone())
        .expect("application must be set before building UI");
    {
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(
            ".preview-disabled-backdrop { background-color: rgba(128, 128, 128, 0.16); border-radius: 6px; }\n\
             .status-icon { color: #9a9996; }\n\
             .status-icon.idle { color: #9a9996; }\n\
             .status-icon.recording { color: #e01b24; }\n\
             .status-icon.streaming { color: #9141ac; }\n\
             .status-icon.reconnecting { color: #e5a50a; }\n\
             .field-error { color: #e01b24; }\n\
             .pending-scene { color: #e5a50a; font-weight: 600; }\n\
             .browser-interact-picture { background-color: #202020; }\n\
             .source-row-button { min-height: 0; min-width: 0; padding: 4px; }\n\
             .mixer-row-button { min-height: 0; min-width: 0; padding: 4px; }",
        );
        if let Some(display) = gtk4::gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    }
    let window = adw::ApplicationWindow::new(&application);
    window.set_title(Some("Camerino"));
    window.set_default_width(1280);
    window.set_default_height(800);
    window.set_size_request(960, 620);

    let header = adw::HeaderBar::new();
    let profile_label = gtk4::Label::new(Some(&format!("Profile: {profile_name}")));
    profile_label.add_css_class("dim-label");
    header.set_title_widget(Some(&profile_label));

    let record_button = gtk4::Button::with_label("Record");
    record_button.set_tooltip_text(Some("Start or stop recording"));
    let pause_button = gtk4::Button::from_icon_name("media-playback-pause-symbolic");
    pause_button.set_tooltip_text(Some("Pause or resume recording"));
    pause_button.set_visible(false);
    let stream_button = gtk4::Button::with_label("Stream");
    stream_button.set_tooltip_text(Some("Start or stop streaming"));
    header.pack_start(&record_button);
    header.pack_start(&pause_button);
    header.pack_start(&stream_button);

    let studio_toggle = gtk4::ToggleButton::with_label("Studio Mode");
    studio_toggle.set_active(initial_studio);
    studio_toggle.set_tooltip_text(Some("Toggle Preview/Program studio mode"));
    let preview_toggle = gtk4::ToggleButton::new();
    update_preview_toggle(&preview_toggle, initial_preview_enabled);
    let prefs_button = gtk4::Button::from_icon_name("preferences-system-symbolic");
    prefs_button.set_tooltip_text(Some("Preferences"));
    let quit_button = gtk4::Button::from_icon_name("application-exit-symbolic");
    quit_button.set_tooltip_text(Some("Quit Camerino"));
    let undo_button = gtk4::Button::from_icon_name("edit-undo-symbolic");
    undo_button.set_tooltip_text(Some("Nothing to undo"));
    undo_button.set_sensitive(false);
    let redo_button = gtk4::Button::from_icon_name("edit-redo-symbolic");
    redo_button.set_tooltip_text(Some("Nothing to redo"));
    redo_button.set_sensitive(false);
    header.pack_end(&quit_button);
    header.pack_end(&prefs_button);
    header.pack_end(&preview_toggle);
    header.pack_end(&studio_toggle);
    header.pack_end(&redo_button);
    header.pack_end(&undo_button);

    let toast_overlay = adw::ToastOverlay::new();

    // Main area: center panes + Inspector
    let main_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    main_box.set_hexpand(true);
    main_box.set_vexpand(true);

    // Center
    let center = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    center.set_hexpand(true);
    center.set_vexpand(true);
    center.set_margin_top(6);
    center.set_margin_bottom(6);
    center.set_margin_start(6);
    center.set_margin_end(6);

    let panes_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    panes_box.set_vexpand(true);
    panes_box.set_hexpand(true);
    panes_box.set_homogeneous(true);

    let preview_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    preview_pane.set_hexpand(true);
    preview_pane.set_vexpand(true);
    let preview_title = gtk4::Label::new(Some("Preview"));
    preview_title.add_css_class("dim-label");
    preview_title.set_xalign(0.0);
    let preview_picture = gtk4::Picture::new();
    preview_picture.set_content_fit(gtk4::ContentFit::Fill);
    preview_picture.set_can_shrink(true);
    preview_picture.set_hexpand(true);
    preview_picture.set_vexpand(true);
    preview_picture.set_size_request(300, 170);
    let preview_rect = Rc::new(Cell::new(PreviewRect::default()));
    let preview_snapped = SnappedPreview::new();
    preview_snapped.set_aspect(initial_canvas_width, initial_canvas_height);
    preview_snapped.set_rect_sink(preview_rect.clone());
    preview_snapped.set_child(&preview_picture);
    preview_snapped.set_hexpand(true);
    preview_snapped.set_vexpand(true);
    let editor_overlay = gtk4::DrawingArea::new();
    editor_overlay.set_hexpand(true);
    editor_overlay.set_vexpand(true);
    editor_overlay.set_can_target(true);
    let preview_backdrop = preview_disabled_backdrop();
    preview_backdrop.set_visible(!initial_preview_enabled);
    let preview_disabled_controls = build_preview_disabled_controls(app_rc, &toast_overlay);
    preview_disabled_controls.set_visible(!initial_preview_enabled);
    let preview_overlay = gtk4::Overlay::new();
    preview_overlay.set_child(Some(&preview_snapped));
    preview_overlay.add_overlay(&preview_backdrop);
    preview_overlay.add_overlay(&editor_overlay);
    preview_overlay.add_overlay(&preview_disabled_controls);
    preview_overlay.set_vexpand(true);
    preview_overlay.set_hexpand(true);
    preview_pane.append(&preview_title);
    preview_pane.append(&preview_overlay);
    panes_box.append(&preview_pane);

    let program_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    program_pane.set_hexpand(true);
    program_pane.set_vexpand(true);
    let program_title = gtk4::Label::new(Some("Program"));
    program_title.add_css_class("dim-label");
    program_title.set_xalign(0.0);
    let program_picture = gtk4::Picture::new();
    program_picture.set_content_fit(gtk4::ContentFit::Fill);
    program_picture.set_can_shrink(true);
    program_picture.set_hexpand(true);
    program_picture.set_vexpand(true);
    program_picture.set_size_request(300, 170);
    let program_snapped = SnappedPreview::new();
    program_snapped.set_aspect(initial_canvas_width, initial_canvas_height);
    program_snapped.set_child(&program_picture);
    program_snapped.set_hexpand(true);
    program_snapped.set_vexpand(true);
    let program_backdrop = preview_disabled_backdrop();
    program_backdrop.set_visible(!initial_preview_enabled);
    let program_disabled_controls = build_preview_disabled_controls(app_rc, &toast_overlay);
    program_disabled_controls.set_visible(!initial_preview_enabled);
    let program_overlay = gtk4::Overlay::new();
    program_overlay.set_child(Some(&program_snapped));
    program_overlay.add_overlay(&program_backdrop);
    program_overlay.add_overlay(&program_disabled_controls);
    program_overlay.set_hexpand(true);
    program_overlay.set_vexpand(true);
    program_pane.append(&program_title);
    program_pane.append(&program_overlay);
    panes_box.append(&program_pane);
    center.append(&panes_box);

    // Transition controls
    let transition_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    transition_box.set_margin_top(2);
    let tr_lbl = gtk4::Label::new(Some("Transition"));
    transition_box.append(&tr_lbl);
    let transition_dropdown = gtk4::DropDown::from_strings(&TRANSITION_NAMES);
    transition_box.append(&transition_dropdown);
    let dur_lbl = gtk4::Label::new(Some("Duration (ms)"));
    transition_box.append(&dur_lbl);
    let duration_spin = spin_new(0.0, 10000.0, 50.0, 0);
    duration_spin.set_value(300.0);
    transition_box.append(&duration_spin);
    let stinger_button = gtk4::Button::with_label("Stinger…");
    stinger_button.set_visible(initial_show_stinger);
    transition_box.append(&stinger_button);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    transition_box.append(&spacer);
    let cut_button = gtk4::Button::with_label("Cut");
    let transition_button = gtk4::Button::with_label("Transition");
    transition_button.add_css_class("suggested-action");
    cut_button.set_visible(initial_studio);
    transition_button.set_visible(initial_studio);
    transition_box.append(&cut_button);
    transition_box.append(&transition_button);
    center.append(&transition_box);
    main_box.append(&center);

    // Right inspector
    let inspector_scroll = gtk4::ScrolledWindow::new();
    inspector_scroll.set_size_request(310, -1);
    inspector_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let inspector_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    inspector_box.set_margin_top(8);
    inspector_box.set_margin_bottom(8);
    inspector_box.set_margin_start(8);
    inspector_box.set_margin_end(8);
    inspector_scroll.set_child(Some(&inspector_box));
    main_box.append(&inspector_scroll);

    // Bottom dock: Scenes | Sources | Audio Mixer (resizable height via Paned below)
    let dock = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    dock.set_size_request(-1, 140);

    // Scenes column
    let scenes_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    scenes_col.set_size_request(220, -1);
    scenes_col.set_margin_top(4);
    scenes_col.set_margin_bottom(6);
    scenes_col.set_margin_start(6);
    scenes_col.set_margin_end(6);
    let scenes_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let scenes_title = gtk4::Label::new(Some("Scenes"));
    scenes_title.add_css_class("heading");
    scenes_title.set_xalign(0.0);
    scenes_title.set_hexpand(true);
    let add_scene_btn = gtk4::Button::from_icon_name("list-add-symbolic");
    add_scene_btn.set_tooltip_text(Some("Add scene"));
    let duplicate_scene_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
    duplicate_scene_btn.set_tooltip_text(Some("Duplicate selected scene"));
    let rename_scene_btn = gtk4::Button::from_icon_name("document-edit-symbolic");
    rename_scene_btn.set_tooltip_text(Some("Rename selected scene"));
    let remove_scene_btn = gtk4::Button::from_icon_name("list-remove-symbolic");
    remove_scene_btn.set_tooltip_text(Some("Remove selected scene"));
    let up_scene_btn = gtk4::Button::from_icon_name("go-up-symbolic");
    up_scene_btn.set_tooltip_text(Some("Move scene up"));
    let down_scene_btn = gtk4::Button::from_icon_name("go-down-symbolic");
    down_scene_btn.set_tooltip_text(Some("Move scene down"));
    scenes_header.append(&scenes_title);
    scenes_header.append(&add_scene_btn);
    scenes_header.append(&duplicate_scene_btn);
    scenes_header.append(&rename_scene_btn);
    scenes_header.append(&remove_scene_btn);
    scenes_header.append(&up_scene_btn);
    scenes_header.append(&down_scene_btn);
    scenes_col.append(&scenes_header);

    let scenes_list = gtk4::ListBox::new();
    scenes_list.set_selection_mode(gtk4::SelectionMode::Single);
    let scenes_scroll = gtk4::ScrolledWindow::new();
    scenes_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    scenes_scroll.set_vexpand(true);
    scenes_scroll.set_child(Some(&scenes_list));
    scenes_col.append(&scenes_scroll);
    dock.append(&scenes_col);
    dock.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    // Sources column
    let sources_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    sources_col.set_size_request(260, -1);
    sources_col.set_margin_top(4);
    sources_col.set_margin_bottom(6);
    sources_col.set_margin_start(6);
    sources_col.set_margin_end(6);
    let sources_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let sources_title = gtk4::Label::new(Some("Sources"));
    sources_title.add_css_class("heading");
    sources_title.set_xalign(0.0);
    sources_title.set_hexpand(true);
    let add_source_btn = gtk4::Button::from_icon_name("list-add-symbolic");
    add_source_btn.set_tooltip_text(Some("Add source"));
    let remove_source_btn = gtk4::Button::from_icon_name("list-remove-symbolic");
    remove_source_btn.set_tooltip_text(Some("Remove selected source from this scene"));
    let up_source_btn = gtk4::Button::from_icon_name("go-up-symbolic");
    up_source_btn.set_tooltip_text(Some("Move source up a layer"));
    let down_source_btn = gtk4::Button::from_icon_name("go-down-symbolic");
    down_source_btn.set_tooltip_text(Some("Move source down a layer"));
    sources_header.append(&sources_title);
    sources_header.append(&add_source_btn);
    sources_header.append(&remove_source_btn);
    sources_header.append(&up_source_btn);
    sources_header.append(&down_source_btn);
    sources_col.append(&sources_header);

    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        add_source_btn.connect_clicked(move |_| {
            open_add_source_dialog(&app_rc, &overlay);
        });
    }

    let sources_list = gtk4::ListBox::new();
    sources_list.set_selection_mode(gtk4::SelectionMode::Single);
    let sources_scroll = gtk4::ScrolledWindow::new();
    sources_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    sources_scroll.set_vexpand(true);
    sources_scroll.set_child(Some(&sources_list));
    sources_col.append(&sources_scroll);
    dock.append(&sources_col);
    dock.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));

    // Audio Mixer column: channel blocks scroll vertically, Output meter pinned at the bottom.
    let mixer_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    mixer_col.set_hexpand(true);
    mixer_col.set_margin_top(4);
    mixer_col.set_margin_bottom(6);
    mixer_col.set_margin_start(6);
    mixer_col.set_margin_end(6);
    let mixer_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let mixer_title = gtk4::Label::new(Some("Audio Mixer"));
    mixer_title.add_css_class("heading");
    mixer_title.set_xalign(0.0);
    mixer_title.set_hexpand(true);
    mixer_header.append(&mixer_title);
    mixer_col.append(&mixer_header);
    let mixer_scroll = gtk4::ScrolledWindow::new();
    mixer_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    mixer_scroll.set_vexpand(true);
    let mixer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    mixer_box.set_margin_top(2);
    mixer_box.set_margin_bottom(2);
    mixer_scroll.set_child(Some(&mixer_box));
    mixer_col.append(&mixer_scroll);
    mixer_col.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let mixer_output_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    mixer_output_box.set_margin_top(2);
    mixer_col.append(&mixer_output_box);
    dock.append(&mixer_col);

    let content_paned = gtk4::Paned::new(gtk4::Orientation::Vertical);
    content_paned.set_wide_handle(true);
    content_paned.set_resize_start_child(true);
    content_paned.set_shrink_start_child(false);
    content_paned.set_shrink_end_child(false);
    content_paned.set_start_child(Some(&main_box));
    content_paned.set_end_child(Some(&dock));
    // At the default 800 px window height this leaves the bottom dock ~240 px.
    content_paned.set_position(480);
    let content_box = content_paned;

    // Bottom status bar: independent flat widgets with symbolic icons and fixed slots.
    let status_idle = StatusIndicator::new("network-idle-symbolic", Some("idle"), false);
    status_idle.set_text("Not streaming");
    let idle_label_width = status_idle.max_text_width(&["Not streaming"]);
    let status_recording = StatusIndicator::new("media-record-symbolic", Some("recording"), false);
    let recording_label_width =
        status_recording.fix_label_width(&["Recording 00:00:00", "Recording (paused) 00:00:00"]);
    let primary_status_slot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    primary_status_slot.set_valign(gtk4::Align::Center);
    primary_status_slot.set_size_request(14 + 4 + idle_label_width.max(recording_label_width), -1);
    primary_status_slot.append(&status_idle.root);

    let status_streaming = StatusIndicator::new(
        "network-transmit-receive-symbolic",
        Some("streaming"),
        false,
    );
    status_streaming.fix_label_width(&[
        "Streaming 00:00:00 · 60000 kbps",
        "Reconnecting 00:00:00 · 60000 kbps",
    ]);
    status_streaming.set_visible(false);
    let pending_status = gtk4::Label::new(None);
    pending_status.set_xalign(0.0);
    pending_status.add_css_class("dim-label");
    pending_status.set_visible(false);
    let left_widgets = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    left_widgets.set_hexpand(true);
    left_widgets.append(&primary_status_slot);
    left_widgets.append(&status_streaming.root);
    left_widgets.append(&pending_status);

    let metric_fps = StatusIndicator::new("video-display-symbolic", None, true);
    metric_fps.fix_label_width(&["FPS 240.0/240.0", "FPS —/240.0"]);
    metric_fps.set_text(&camerino_host::metrics::format_fps(
        false,
        0.0,
        initial_canvas_fps,
    ));
    let metric_gpu = StatusIndicator::new("applications-graphics-symbolic", None, true);
    metric_gpu.fix_label_width(&["GPU 100%", "GPU —"]);
    metric_gpu.set_text("GPU —");
    metric_gpu.set_visible(false);
    let metric_vram = StatusIndicator::new("drive-harddisk-solidstate-symbolic", None, true);
    metric_vram.fix_label_width(&["VRAM 99999 MB", "VRAM —"]);
    metric_vram.set_text("VRAM —");
    metric_vram.set_visible(false);
    let metric_cpu = StatusIndicator::new("applications-system-symbolic", None, true);
    metric_cpu.fix_label_width(&["CPU 100.0%", "CPU —"]);
    metric_cpu.set_text("CPU —");
    let metric_ram = StatusIndicator::new("drive-harddisk-symbolic", None, true);
    metric_ram.fix_label_width(&["RAM 99999 MB", "RAM —"]);
    metric_ram.set_text("RAM —");
    let right_widgets = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    right_widgets.append(&metric_fps.root);
    right_widgets.append(&metric_gpu.root);
    right_widgets.append(&metric_vram.root);
    right_widgets.append(&metric_cpu.root);
    right_widgets.append(&metric_ram.root);

    let status_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    status_bar.set_margin_top(4);
    status_bar.set_margin_bottom(4);
    status_bar.set_margin_start(8);
    status_bar.set_margin_end(8);
    status_bar.append(&left_widgets);
    status_bar.append(&right_widgets);
    let bottom_bar = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    bottom_bar.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    bottom_bar.append(&status_bar);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content_box));
    toolbar.add_bottom_bar(&bottom_bar);
    toast_overlay.set_child(Some(&toolbar));
    window.set_content(Some(&toast_overlay));

    let ui = Ui {
        window: window.clone(),
        record_button: record_button.clone(),
        pause_button: pause_button.clone(),
        stream_button: stream_button.clone(),
        status_idle,
        status_recording,
        status_streaming,
        pending_status,
        primary_status_slot,
        metric_fps,
        metric_gpu,
        metric_vram,
        metric_cpu,
        metric_ram,
        profile_label: profile_label.clone(),
        studio_toggle: studio_toggle.clone(),
        preview_toggle: preview_toggle.clone(),
        undo_button: undo_button.clone(),
        redo_button: redo_button.clone(),
        scenes_list: scenes_list.clone(),
        sources_list: sources_list.clone(),
        scene_ids: Rc::new(RefCell::new(Vec::new())),
        source_ids: Rc::new(RefCell::new(Vec::new())),
        preview_picture: preview_picture.clone(),
        program_picture: program_picture.clone(),
        preview_snapped: preview_snapped.clone(),
        program_snapped: program_snapped.clone(),
        preview_backdrop: preview_backdrop.clone(),
        preview_disabled_controls: preview_disabled_controls.clone(),
        program_backdrop: program_backdrop.clone(),
        program_disabled_controls: program_disabled_controls.clone(),
        program_pane: program_pane.clone(),
        preview_title: preview_title.clone(),
        program_title: program_title.clone(),
        editor_overlay: editor_overlay.clone(),
        cut_button: cut_button.clone(),
        transition_button: transition_button.clone(),
        transition_dropdown: transition_dropdown.clone(),
        duration_spin: duration_spin.clone(),
        stinger_button: stinger_button.clone(),
        inspector_box: inspector_box.clone(),
        mixer_box: mixer_box.clone(),
        mixer_output_box: mixer_output_box.clone(),
        mixer_vus: Rc::new(RefCell::new(HashMap::new())),
        toast_overlay: toast_overlay.clone(),
        syncing_lists: Rc::new(Cell::new(false)),
        syncing_toggle: Rc::new(Cell::new(false)),
        syncing_preview_toggle: Rc::new(Cell::new(false)),
        syncing_transition: Rc::new(Cell::new(false)),
        preview_tick_id: None,
        preview_busy_retry: false,
        program_busy_retry: false,
        pending_preview_texture: None,
        pending_program_texture: None,
        dmabuf_formats: None,
        drag_state: Rc::new(RefCell::new(DragState::default())),
        inspector_status: Rc::new(RefCell::new(None)),
        inspector_background_status: Rc::new(RefCell::new(None)),
        last_rev: u64::MAX,
        last_preview_scene: String::new(),
        last_program_scene: String::new(),
        last_editor_scene: String::new(),
        last_editor_scene_sources: Vec::new(),
        last_selected_source: None,
        last_selected_channel: None,
        last_mixer_signature: Vec::new(),
        last_studio: !initial_studio,
        last_preview_enabled: initial_preview_enabled,
        last_transition_active: false,
        last_pending_scene: None,
        dmabuf_disabled: std::env::var("GSK_RENDERER")
            .map(|r| r.eq_ignore_ascii_case("cairo"))
            .unwrap_or(false),
        dmabuf_warned: std::env::var("GSK_RENDERER")
            .map(|r| r.eq_ignore_ascii_case("cairo"))
            .unwrap_or(false),
        last_meter_tick: Instant::now() - Duration::from_secs(1),
        last_metrics_tick: Instant::now() - Duration::from_secs(1),
        last_stream_icon_class: "streaming",
        last_primary_status_mode: "idle",
        last_outputs_active: false,
        metrics_active: false,
        fps_measured: 0.0,
        cpu_percent: None,
        ram_mb: None,
        system_monitor: camerino_host::metrics::SystemMonitor::start(),
        gpu_monitor: camerino_host::metrics::GpuMonitor::start(),
    };

    // ---- Callbacks ----

    // Header buttons
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        record_button.connect_clicked(move |_| {
            let res = { app_rc.borrow_mut().do_record_action("toggle") };
            if let Err(e) = res {
                toast(&overlay, &e);
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        pause_button.connect_clicked(move |_| {
            let res = {
                let mut app = app_rc.borrow_mut();
                let paused = app
                    .engine
                    .recording
                    .as_ref()
                    .map(|h| h.is_paused())
                    .unwrap_or(false);
                if paused {
                    app.do_record_action("resume")
                } else {
                    app.do_record_action("pause")
                }
            };
            if let Err(e) = res {
                toast(&overlay, &e);
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        stream_button.connect_clicked(move |_| {
            let res = camerino_host::app::request_stream_action(&app_rc, "toggle", None);
            if let Err(e) = res {
                toast(&overlay, &e);
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let syncing = ui.syncing_toggle.clone();
        studio_toggle.connect_toggled(move |btn| {
            if syncing.get() {
                return;
            }
            let mut app = app_rc.borrow_mut();
            if app.engine.transition_active() || app.engine.scene_change_pending() {
                syncing.set(true);
                btn.set_active(app.profile.studio_mode);
                syncing.set(false);
                return;
            }
            if app.profile.studio_mode != btn.is_active() {
                app.profile.studio_mode = btn.is_active();
                app.commit_profile_raw();
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let syncing = ui.syncing_preview_toggle.clone();
        let overlay = toast_overlay.clone();
        preview_toggle.connect_toggled(move |btn| {
            if syncing.get() {
                return;
            }
            let enabled = btn.is_active();
            update_preview_toggle(btn, enabled);
            if let Err(e) = set_preview_enabled(&app_rc, enabled) {
                toast(&overlay, &format!("Failed to save global config: {e}"));
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        undo_button.connect_clicked(move |_| perform_history(&app_rc, true));
    }
    {
        let app_rc = app_rc.clone();
        redo_button.connect_clicked(move |_| perform_history(&app_rc, false));
    }
    // Document-level Undo/Redo shortcuts. Capture phase so text fields do not run
    // their own native undo in parallel with the Profile history.
    {
        let app_rc = app_rc.clone();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, state| {
            let control = state.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
            let shift = state.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
            let alt = state.contains(gtk4::gdk::ModifierType::ALT_MASK);
            if control && !alt {
                let ch = key.to_unicode().map(|c| c.to_ascii_lowercase());
                match ch {
                    Some('z') => {
                        perform_history(&app_rc, !shift);
                        return glib::Propagation::Stop;
                    }
                    Some('y') => {
                        perform_history(&app_rc, false);
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
    }
    {
        let app_rc = app_rc.clone();
        prefs_button.connect_clicked(move |_| {
            app_rc.borrow_mut().history.break_coalesce();
            open_preferences(&app_rc);
        });
    }
    {
        let app_rc = app_rc.clone();
        quit_button.connect_clicked(move |_| {
            if let Err(e) = camerino_host::app::request_quit(&app_rc, None) {
                camerino_host::app::report_ui_error(&app_rc, &e);
            }
        });
    }

    // Window close
    {
        let app_rc = app_rc.clone();
        window.connect_close_request(move |_| {
            let mode = { app_rc.borrow().global.on_window_close.clone() };
            match mode {
                WindowClose::Background => {
                    app_rc.borrow_mut().hide_window();
                    glib::Propagation::Stop
                }
                WindowClose::Quit => {
                    if let Err(e) = camerino_host::app::request_quit(&app_rc, None) {
                        camerino_host::app::report_ui_error(&app_rc, &e);
                    }
                    glib::Propagation::Stop
                }
            }
        });
    }

    // Scenes list
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        let ui_scene_ids = ui.scene_ids.clone();
        let syncing = ui.syncing_lists.clone();
        scenes_list.connect_row_selected(move |_, row| {
            if syncing.get() {
                return;
            }
            let Some(row) = row else { return };
            let idx = row.index() as usize;
            let id = { ui_scene_ids.borrow().get(idx).cloned() };
            if let Some(id) = id {
                let res = {
                    let mut app = app_rc.borrow_mut();
                    app.history.break_coalesce();
                    app.engine.select_scene_preview(&id)
                };
                if let Err(e) = res {
                    toast(&overlay, &e);
                    let mut app = app_rc.borrow_mut();
                    app.profile_rev = app.profile_rev.wrapping_add(1);
                }
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        add_scene_btn.connect_clicked(move |_| {
            let app_rc2 = app_rc.clone();
            let overlay = overlay.clone();
            let default_name = {
                let app = app_rc.borrow();
                default_new_scene_name(&app.profile)
            };
            let initial = default_name.clone();
            let app_validate = app_rc.clone();
            let default_validate = default_name.clone();
            prompt_text_validated(
                &app_rc,
                "New Scene",
                &initial,
                move |input| {
                    let candidate = if input.trim().is_empty() {
                        default_validate.clone()
                    } else {
                        input.to_string()
                    };
                    let app = app_validate.borrow();
                    validate_scene_name(&app.profile, None, &candidate)
                },
                move |name| {
                    let res = app_rc2.borrow_mut().add_scene(&name);
                    if let Err(e) = res {
                        toast(&overlay, &e);
                    }
                },
            );
        });
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        duplicate_scene_btn.connect_clicked(move |_| {
            let app_rc2 = app_rc.clone();
            let overlay = overlay.clone();
            let source_id = app_rc.borrow().editor_scene_id();
            let initial = {
                let app = app_rc.borrow();
                let Some(initial) = default_duplicate_scene_name(&app.profile, &source_id) else {
                    return;
                };
                initial
            };
            let app_validate = app_rc.clone();
            prompt_text_validated(
                &app_rc,
                "Duplicate Scene",
                &initial,
                move |input| {
                    let app = app_validate.borrow();
                    validate_scene_name(&app.profile, None, input)
                },
                move |name| {
                    let res = app_rc2.borrow_mut().duplicate_scene(&source_id, &name);
                    if let Err(e) = res {
                        toast(&overlay, &e);
                    }
                },
            );
        });
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        rename_scene_btn.connect_clicked(move |_| {
            let app_rc2 = app_rc.clone();
            let overlay = overlay.clone();
            let scene_id = app_rc.borrow().editor_scene_id();
            let initial = {
                let app = app_rc.borrow();
                let Some(scene) = app.profile.scene(&scene_id) else {
                    return;
                };
                scene.name.clone()
            };
            let app_validate = app_rc.clone();
            let scene_validate = scene_id.clone();
            prompt_text_validated(
                &app_rc,
                "Rename Scene",
                &initial,
                move |input| {
                    let app = app_validate.borrow();
                    validate_scene_name(&app.profile, Some(&scene_validate), input)
                },
                move |name| {
                    let res = app_rc2.borrow_mut().rename_scene(&scene_id, &name);
                    if let Err(e) = res {
                        toast(&overlay, &e);
                    }
                },
            );
        });
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        remove_scene_btn.connect_clicked(move |_| {
            let id = app_rc.borrow().editor_scene_id();
            if let Err(e) = request_remove_scene(&app_rc, &id) {
                toast(&overlay, &e);
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        up_scene_btn.connect_clicked(move |_| {
            let mut app = app_rc.borrow_mut();
            let id = app.editor_scene_id();
            app.move_scene(&id, true);
        });
    }
    {
        let app_rc = app_rc.clone();
        down_scene_btn.connect_clicked(move |_| {
            let mut app = app_rc.borrow_mut();
            let id = app.editor_scene_id();
            app.move_scene(&id, false);
        });
    }

    // Sources list selection
    {
        let app_rc = app_rc.clone();
        let ui_source_ids = ui.source_ids.clone();
        let syncing = ui.syncing_lists.clone();
        sources_list.connect_row_selected(move |_, row| {
            if syncing.get() {
                return;
            }
            let Some(row) = row else { return };
            let idx = row.index() as usize;
            let id = { ui_source_ids.borrow().get(idx).cloned() };
            if let Some(id) = id {
                let mut app = app_rc.borrow_mut();
                if app.selected_source_id.as_deref() != Some(id.as_str()) {
                    app.history.break_coalesce();
                }
                app.selected_source_id = Some(id);
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        remove_source_btn.connect_clicked(move |_| {
            let id = app_rc.borrow().selected_source_id.clone();
            let Some(id) = id else {
                return;
            };
            if let Err(e) = request_remove_source(&app_rc, &id) {
                toast(&overlay, &e);
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        up_source_btn.connect_clicked(move |_| {
            let mut app = app_rc.borrow_mut();
            let Some(id) = app.selected_source_id.clone() else {
                return;
            };
            let editor_scene = app.editor_scene_id();
            let mut moved = false;
            if let Some(scene) = app.profile.scene_mut(&editor_scene) {
                if let Some(pos) = scene.placements.iter().position(|p| p.source_id == id) {
                    if pos + 1 < scene.placements.len() {
                        scene.placements.swap(pos, pos + 1);
                        moved = true;
                    }
                }
            }
            if moved {
                app.commit_profile("Move Source Up");
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        down_source_btn.connect_clicked(move |_| {
            let mut app = app_rc.borrow_mut();
            let Some(id) = app.selected_source_id.clone() else {
                return;
            };
            let editor_scene = app.editor_scene_id();
            let mut moved = false;
            if let Some(scene) = app.profile.scene_mut(&editor_scene) {
                if let Some(pos) = scene.placements.iter().position(|p| p.source_id == id) {
                    if pos > 0 {
                        scene.placements.swap(pos, pos - 1);
                        moved = true;
                    }
                }
            }
            if moved {
                app.commit_profile("Move Source Down");
            }
        });
    }

    // Transition controls
    {
        let app_rc = app_rc.clone();
        let syncing = ui.syncing_transition.clone();
        transition_dropdown.connect_selected_notify(move |dd| {
            if syncing.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(id) = TRANSITION_IDS.get(idx) {
                let mut app = app_rc.borrow_mut();
                app.profile.transitions.selected = id.to_string();
                app.apply_live("Select Transition", None);
            }
        });
    }
    break_coalesce_on_focus_leave(&duration_spin, app_rc);
    {
        let app_rc = app_rc.clone();
        let syncing = ui.syncing_transition.clone();
        duration_spin.connect_value_changed(move |s| {
            if syncing.get() {
                return;
            }
            let v = s.value() as u32;
            let mut app = app_rc.borrow_mut();
            let sel = app.profile.transitions.selected.clone();
            if sel.starts_with("slide_") {
                app.profile.transitions.slide_duration_ms = v;
            } else if sel == "fade" || sel == "random" {
                app.profile.transitions.fade_duration_ms = v;
            }
            app.apply_live("Change Transition Duration", Some("transition-duration"));
        });
    }
    {
        let app_rc = app_rc.clone();
        stinger_button.connect_clicked(move |_| open_stinger_dialog(&app_rc));
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        cut_button.connect_clicked(move |_| {
            let res = {
                let mut app = app_rc.borrow_mut();
                app.history.break_coalesce();
                let res = app.engine.cut_to_preview();
                if res.is_ok() {
                    app.profile_rev = app.profile_rev.wrapping_add(1);
                }
                res
            };
            if let Err(e) = res {
                toast(&overlay, &e);
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        transition_button.connect_clicked(move |_| {
            let res = {
                let mut app = app_rc.borrow_mut();
                app.history.break_coalesce();
                app.engine.take_transition()
            };
            match res {
                Ok(()) => {
                    let mut app = app_rc.borrow_mut();
                    app.profile_rev = app.profile_rev.wrapping_add(1);
                }
                Err(e) => toast(&overlay, &e),
            }
        });
    }

    // Preview editor draw + input
    {
        let app_rc = app_rc.clone();
        let drag = ui.drag_state.clone();
        let preview_rect = preview_rect.clone();
        editor_overlay.set_draw_func(move |_, cr, _w, _h| {
            let (guides, hover_handle, active_resize, active_rotate, orig, drag_active) = {
                let d = drag.borrow();
                let active = match d.mode {
                    DragMode::Resize(handle) => Some(handle),
                    _ => None,
                };
                (
                    d.guides,
                    d.hover_handle,
                    active,
                    d.mode == DragMode::Rotate,
                    d.orig,
                    d.active,
                )
            };
            let (placement, canvas_w, canvas_h, preview_enabled, transition_active) = {
                let app = app_rc.borrow();
                let editor_scene = app.editor_scene_id();
                let placement = app
                    .selected_source_id
                    .as_ref()
                    .and_then(|id| {
                        app.profile
                            .scene(&editor_scene)
                            .and_then(|s| s.placements.iter().find(|p| &p.source_id == id))
                    })
                    .cloned();
                (
                    placement,
                    app.profile.canvas.width as f64,
                    app.profile.canvas.height as f64,
                    app.global.preview.enabled,
                    app.engine.transition_active(),
                )
            };
            if !preview_enabled || transition_active {
                return;
            }
            let Some(src) = placement else { return };
            if !src.visible {
                return;
            }
            if let Some(source) = app_rc.borrow().profile.source(&src.source_id) {
                if source.kind.is_audio() {
                    return;
                }
            }
            let Some((scale, off_x, off_y)) =
                preview_snap::view_transform(preview_rect.get(), canvas_w, canvas_h)
            else {
                return;
            };
            let rect = bounds::placement_box(&src);
            let rotation = bounds::normalize_rotation(src.rotation);
            cr.set_source_rgba(0.25, 0.65, 0.98, 0.8);
            cr.set_line_width(1.0);
            if let Some(gx) = guides.x {
                let gx = off_x + gx as f64 * scale;
                cr.move_to(gx, off_y);
                cr.line_to(gx, off_y + canvas_h * scale);
                let _ = cr.stroke();
            }
            if let Some(gy) = guides.y {
                let gy = off_y + gy as f64 * scale;
                cr.move_to(off_x, gy);
                cr.line_to(off_x + canvas_w * scale, gy);
                let _ = cr.stroke();
            }
            cr.set_source_rgba(0.25, 0.65, 0.98, 0.95);
            cr.set_line_width(2.0);
            let corners = [
                (rect.x, rect.y),
                (rect.x + rect.w, rect.y),
                (rect.x + rect.w, rect.y + rect.h),
                (rect.x, rect.y + rect.h),
            ];
            for (index, (lx, ly)) in corners.into_iter().enumerate() {
                let (sx, sy) = local_point_to_screen(rect, lx, ly, rotation, scale, off_x, off_y);
                if index == 0 {
                    cr.move_to(sx, sy);
                } else {
                    cr.line_to(sx, sy);
                }
            }
            cr.close_path();
            let _ = cr.stroke();
            if !src.locked {
                let active_handle = if drag_active {
                    active_resize.map(|handle| {
                        effective_resize_handle(
                            bounds::Rect {
                                x: orig.0,
                                y: orig.1,
                                w: orig.2,
                                h: orig.3,
                            },
                            rect,
                            handle,
                        )
                    })
                } else {
                    None
                };
                let half = HANDLE_SIZE_PX / 2.0;
                for handle in ResizeHandle::ALL {
                    let (hx, hy) = handle_screen_point(rect, handle, scale, off_x, off_y, rotation);
                    let highlighted = if drag_active {
                        active_handle == Some(handle)
                    } else {
                        hover_handle == Some(CanvasHandle::Resize(handle))
                    };
                    if highlighted {
                        cr.set_source_rgba(0.55, 0.80, 1.0, 1.0);
                    } else {
                        cr.set_source_rgba(0.25, 0.65, 0.98, 1.0);
                    }
                    cr.rectangle(hx - half, hy - half, HANDLE_SIZE_PX, HANDLE_SIZE_PX);
                    let _ = cr.fill();
                    if highlighted {
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
                        cr.set_line_width(1.0);
                        cr.rectangle(hx - half, hy - half, HANDLE_SIZE_PX, HANDLE_SIZE_PX);
                        let _ = cr.stroke();
                    }
                }
                let (top_x, top_y) = local_point_to_screen(
                    rect,
                    rect.x + rect.w * 0.5,
                    rect.y,
                    rotation,
                    scale,
                    off_x,
                    off_y,
                );
                let (rhx, rhy) = rotate_handle_screen_point(rect, scale, off_x, off_y, rotation);
                cr.set_source_rgba(0.25, 0.65, 0.98, 0.8);
                cr.set_line_width(1.0);
                cr.move_to(top_x, top_y);
                cr.line_to(rhx, rhy);
                let _ = cr.stroke();
                let rotate_highlighted = if drag_active {
                    active_rotate
                } else {
                    hover_handle == Some(CanvasHandle::Rotate)
                };
                if rotate_highlighted {
                    cr.set_source_rgba(0.55, 0.80, 1.0, 1.0);
                } else {
                    cr.set_source_rgba(0.25, 0.65, 0.98, 1.0);
                }
                cr.arc(
                    rhx,
                    rhy,
                    ROTATE_HANDLE_RADIUS_PX,
                    0.0,
                    std::f64::consts::TAU,
                );
                let _ = cr.fill();
                if rotate_highlighted {
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.9);
                    cr.set_line_width(1.0);
                    cr.arc(
                        rhx,
                        rhy,
                        ROTATE_HANDLE_RADIUS_PX,
                        0.0,
                        std::f64::consts::TAU,
                    );
                    let _ = cr.stroke();
                }
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let drag = ui.drag_state.clone();
        let area = editor_overlay.clone();
        let preview_rect_pressed = preview_rect.clone();
        let gesture = gtk4::GestureClick::new();
        gesture.set_button(1);
        let app_rc_pressed = app_rc.clone();
        let drag_pressed = drag.clone();
        let area_pressed = area.clone();
        gesture.connect_pressed(move |gesture, _n, px, py| {
            {
                let app = app_rc_pressed.borrow();
                if !app.global.preview.enabled || app.engine.transition_active() {
                    return;
                }
            }
            let state = gesture.current_event_state();
            let ctrl = state.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
            let shift = state.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
            let started_cursor: Option<&'static str> = {
                let mut app = app_rc_pressed.borrow_mut();
                let cw = app.profile.canvas.width as f64;
                let ch = app.profile.canvas.height as f64;
                let Some((scale, off_x, off_y)) =
                    preview_snap::view_transform(preview_rect_pressed.get(), cw, ch)
                else {
                    return;
                };
                let cx = (px - off_x) / scale;
                let cy = (py - off_y) / scale;
                if let Some((id, rect, rotation, handle)) =
                    selected_handle_at(&app, scale, off_x, off_y, px, py)
                {
                    let mut d = drag_pressed.borrow_mut();
                    d.active = true;
                    d.dragging = false;
                    d.source_id = Some(id);
                    d.start_widget = (px, py);
                    d.start_canvas = (cx as f32, cy as f32);
                    d.orig = (rect.x, rect.y, rect.w, rect.h);
                    d.orig_rotation = rotation;
                    d.last_canvas = d.start_canvas;
                    d.last_ctrl = ctrl;
                    d.last_shift = shift;
                    d.guides = camerino_model::snapping::SnapGuides::default();
                    match handle {
                        CanvasHandle::Resize(resize_handle) => {
                            d.mode = DragMode::Resize(resize_handle);
                            d.hover_handle = Some(CanvasHandle::Resize(resize_handle));
                            d.start_angle = 0.0;
                            Some(handle_cursor_name(resize_handle, rotation))
                        }
                        CanvasHandle::Rotate => {
                            let center_x = rect.x + rect.w * 0.5;
                            let center_y = rect.y + rect.h * 0.5;
                            d.mode = DragMode::Rotate;
                            d.hover_handle = Some(CanvasHandle::Rotate);
                            d.start_angle = (cy as f32 - center_y)
                                .atan2(cx as f32 - center_x)
                                .to_degrees();
                            Some("grabbing")
                        }
                    }
                } else if let Some((id, rect, rotation)) = placement_hit_at(&app, cx, cy) {
                    if app.selected_source_id.as_deref() != Some(id.as_str()) {
                        app.history.break_coalesce();
                    }
                    app.selected_source_id = Some(id.clone());
                    let mut d = drag_pressed.borrow_mut();
                    d.active = true;
                    d.dragging = false;
                    d.mode = DragMode::Move;
                    d.source_id = Some(id);
                    d.start_widget = (px, py);
                    d.start_canvas = (cx as f32, cy as f32);
                    d.orig = (rect.x, rect.y, rect.w, rect.h);
                    d.orig_rotation = rotation;
                    d.start_angle = 0.0;
                    d.last_canvas = d.start_canvas;
                    d.last_ctrl = ctrl;
                    d.last_shift = shift;
                    d.guides = camerino_model::snapping::SnapGuides::default();
                    d.hover_handle = None;
                    Some("move")
                } else {
                    None
                }
            };
            if let Some(cursor) = started_cursor {
                set_editor_cursor(&area_pressed, &drag_pressed, Some(cursor));
            }
            area_pressed.queue_draw();
        });
        editor_overlay.add_controller(gesture);
    }
    {
        let app_rc = app_rc.clone();
        let drag = ui.drag_state.clone();
        let area = editor_overlay.clone();
        let preview_rect_motion = preview_rect.clone();
        let motion = gtk4::EventControllerMotion::new();
        let area_leave = editor_overlay.clone();
        let drag_leave = ui.drag_state.clone();
        let app_rc_motion = app_rc.clone();
        motion.connect_motion(move |motion, px, py| {
            let state = motion.current_event_state();
            let blocked = {
                let app = app_rc_motion.borrow();
                !app.global.preview.enabled || app.engine.transition_active()
            };
            if blocked {
                let had_hover = {
                    let mut d = drag.borrow_mut();
                    let had = d.hover_handle.is_some();
                    d.hover_handle = None;
                    had
                };
                set_editor_cursor(&area, &drag, None);
                if had_hover {
                    area.queue_draw();
                }
                return;
            }
            let (active, dragging, start_widget) = {
                let d = drag.borrow();
                (d.active, d.dragging, d.start_widget)
            };
            if !active {
                let hover = {
                    let app = app_rc_motion.borrow();
                    let cw = app.profile.canvas.width as f64;
                    let ch = app.profile.canvas.height as f64;
                    if let Some((scale, off_x, off_y)) =
                        preview_snap::view_transform(preview_rect_motion.get(), cw, ch)
                    {
                        let cx = (px - off_x) / scale;
                        let cy = (py - off_y) / scale;
                        if let Some((_, _, rotation, handle)) =
                            selected_handle_at(&app, scale, off_x, off_y, px, py)
                        {
                            Some(Some((handle, rotation)))
                        } else if placement_hit_at(&app, cx, cy).is_some() {
                            Some(None)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                let (new_hover, cursor) = match hover {
                    Some(Some((handle, rotation))) => {
                        let cursor = match handle {
                            CanvasHandle::Resize(resize_handle) => {
                                handle_cursor_name(resize_handle, rotation)
                            }
                            CanvasHandle::Rotate => "grab",
                        };
                        (Some(handle), Some(cursor))
                    }
                    Some(None) => (None, Some("move")),
                    None => (None, None),
                };
                let hover_changed = {
                    let mut d = drag.borrow_mut();
                    if d.hover_handle != new_hover {
                        d.hover_handle = new_hover;
                        true
                    } else {
                        false
                    }
                };
                set_editor_cursor(&area, &drag, cursor);
                if hover_changed {
                    area.queue_draw();
                }
                return;
            }
            if !dragging {
                let dx_px = px - start_widget.0;
                let dy_px = py - start_widget.1;
                if dx_px * dx_px + dy_px * dy_px < DRAG_START_DISTANCE_PX * DRAG_START_DISTANCE_PX {
                    return;
                }
                drag.borrow_mut().dragging = true;
            }
            let (cw, ch) = {
                let app = app_rc_motion.borrow();
                (
                    app.profile.canvas.width as f64,
                    app.profile.canvas.height as f64,
                )
            };
            let Some((scale, off_x, off_y)) =
                preview_snap::view_transform(preview_rect_motion.get(), cw, ch)
            else {
                return;
            };
            let cx = ((px - off_x) / scale) as f32;
            let cy = ((py - off_y) / scale) as f32;
            apply_drag_at(
                &app_rc_motion,
                &drag,
                &area,
                cx,
                cy,
                DragModifiers {
                    ctrl: state.contains(gtk4::gdk::ModifierType::CONTROL_MASK),
                    shift: state.contains(gtk4::gdk::ModifierType::SHIFT_MASK),
                    finalize: false,
                },
            );
            area.queue_draw();
        });
        motion.connect_leave(move |_| {
            let (active, had_hover) = {
                let mut d = drag_leave.borrow_mut();
                let active = d.active;
                let had = d.hover_handle.take().is_some();
                (active, had)
            };
            if !active {
                set_editor_cursor(&area_leave, &drag_leave, None);
                if had_hover {
                    area_leave.queue_draw();
                }
            }
        });
        editor_overlay.add_controller(motion);
    }
    {
        let app_rc = app_rc.clone();
        let drag = ui.drag_state.clone();
        let area = editor_overlay.clone();
        let gesture = gtk4::GestureClick::new();
        gesture.set_button(1);
        gesture.connect_released(move |_, _, _, _| {
            let (was_active, was_dragging, mode, orig) = {
                let d = drag.borrow();
                (d.active, d.dragging, d.mode, d.orig)
            };
            if was_active && was_dragging {
                let (cx, cy, ctrl, shift) = {
                    let d = drag.borrow();
                    (d.last_canvas.0, d.last_canvas.1, d.last_ctrl, d.last_shift)
                };
                apply_drag_at(
                    &app_rc,
                    &drag,
                    &area,
                    cx,
                    cy,
                    DragModifiers {
                        ctrl,
                        shift,
                        finalize: true,
                    },
                );
            }
            let final_hover = if was_active {
                match mode {
                    DragMode::Resize(handle) => {
                        let app = app_rc.borrow();
                        let scene_id = app.editor_scene_id();
                        app.selected_source_id.as_ref().and_then(|id| {
                            let placement = app
                                .profile
                                .scene(&scene_id)?
                                .placements
                                .iter()
                                .find(|p| &p.source_id == id)?;
                            Some(CanvasHandle::Resize(effective_resize_handle(
                                bounds::Rect {
                                    x: orig.0,
                                    y: orig.1,
                                    w: orig.2,
                                    h: orig.3,
                                },
                                bounds::placement_box(placement),
                                handle,
                            )))
                        })
                    }
                    DragMode::Rotate | DragMode::Move | DragMode::None => None,
                }
            } else {
                None
            };
            {
                let mut d = drag.borrow_mut();
                d.active = false;
                d.dragging = false;
                d.mode = DragMode::None;
                d.source_id = None;
                d.guides = camerino_model::snapping::SnapGuides::default();
                d.hover_handle = final_hover;
            }
            if was_active && was_dragging {
                let label = match mode {
                    DragMode::Resize(_) => "Resize Source",
                    DragMode::Rotate => "Rotate Source",
                    DragMode::Move | DragMode::None => "Move Source",
                };
                app_rc.borrow_mut().commit_profile(label);
                area.queue_draw();
            } else if was_active {
                area.queue_draw();
            }
        });
        editor_overlay.add_controller(gesture);
    }
    {
        let app_rc = app_rc.clone();
        let drag = ui.drag_state.clone();
        let area = editor_overlay.clone();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_modifiers(move |_, state| {
            let ctrl = state.contains(gtk4::gdk::ModifierType::CONTROL_MASK);
            let shift = state.contains(gtk4::gdk::ModifierType::SHIFT_MASK);
            let refresh = {
                let d = drag.borrow();
                d.active && d.dragging && (d.last_ctrl != ctrl || d.last_shift != shift)
            };
            if refresh {
                let (cx, cy) = {
                    let d = drag.borrow();
                    d.last_canvas
                };
                apply_drag_at(
                    &app_rc,
                    &drag,
                    &area,
                    cx,
                    cy,
                    DragModifiers {
                        ctrl,
                        shift,
                        finalize: false,
                    },
                );
                area.queue_draw();
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
    }

    ui
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn add_source_by_index(app_rc: &Rc<RefCell<App>>, idx: usize) -> Result<(), String> {
    let mut app = app_rc.borrow_mut();
    let canvas_w = app.profile.canvas.width;
    let canvas_h = app.profile.canvas.height;
    let (kind, name): (SourceKind, String) = match idx {
        0 => (
            SourceKind::Monitor {
                restore_token: None,
            },
            "Monitor".to_string(),
        ),
        1 => (
            SourceKind::Window {
                restore_token: None,
            },
            "Window".to_string(),
        ),
        2 => {
            let cams = app.list_cameras();
            if let Some((id, nname, desc, _)) = cams.first() {
                (
                    SourceKind::Camera {
                        node_id: *id,
                        node_name: nname.clone(),
                        format: None,
                        controls: BTreeMap::new(),
                        background_removal: BackgroundRemovalConfig::default(),
                    },
                    format!("Camera: {}", truncate_chars(desc, 20)),
                )
            } else {
                (
                    SourceKind::Camera {
                        node_id: 0,
                        node_name: String::new(),
                        format: None,
                        controls: BTreeMap::new(),
                        background_removal: BackgroundRemovalConfig::default(),
                    },
                    "Camera".to_string(),
                )
            }
        }
        3 => (
            SourceKind::Image {
                path: String::new(),
            },
            "Image".to_string(),
        ),
        4 => (
            SourceKind::Text {
                text: "Camerino".to_string(),
                font_family: "Sans".to_string(),
                font_size: 72.0,
                color: "#ffffff".to_string(),
                max_width: 0.0,
            },
            "Text".to_string(),
        ),
        5 => (
            SourceKind::SolidColor {
                color: "#204a87".to_string(),
            },
            "Solid Color".to_string(),
        ),
        6 => (
            SourceKind::Media {
                path: String::new(),
                loop_playback: false,
            },
            "Media".to_string(),
        ),
        7 => (
            SourceKind::Browser {
                mode: BrowserMode::Url,
                url: String::new(),
                path: String::new(),
                html: String::new(),
                css: String::new(),
                js: String::new(),
                transparent: false,
                muted: false,
                base_width: 1280,
                base_height: 720,
            },
            "Browser".to_string(),
        ),
        8 => (
            SourceKind::AudioInput { device: None },
            unique_source_name(&app.profile, "Microphone / Aux"),
        ),
        9 => (
            SourceKind::AudioOutput { device: None },
            unique_source_name(&app.profile, "System Audio"),
        ),
        _ => return Err("Unknown source type".to_string()),
    };
    let _ = (canvas_w, canvas_h);
    app.add_source_to_preview_scene(kind, &name)?;
    Ok(())
}

struct GuiBridgeImpl;

impl GuiBridge for GuiBridgeImpl {
    fn is_built(&self) -> bool {
        UI.with(|cell| cell.borrow().is_some())
    }

    fn build(&self, app_rc: &Rc<RefCell<App>>) {
        let ui = build_ui(app_rc);
        put_ui(ui);
    }

    fn present(&self) {
        UI.with(|cell| {
            if let Some(ui) = cell.borrow().as_ref() {
                ui.window.present();
            }
        });
    }

    fn hide(&self) {
        UI.with(|cell| {
            if let Some(ui) = cell.borrow().as_ref() {
                ui.window.set_visible(false);
            }
        });
    }

    fn toast(&self, message: &str) -> bool {
        let Some(overlay) = ui_toast_overlay() else {
            return false;
        };
        overlay.add_toast(adw::Toast::new(message));
        true
    }

    fn confirmation_open(&self) -> bool {
        PENDING_CONFIRM.with(|cell| cell.borrow().is_some())
    }

    fn confirmation_action(&self) -> Option<PendingConfirmAction> {
        PENDING_CONFIRM.with(|cell| cell.borrow().as_ref().map(|pending| pending.action.clone()))
    }

    #[allow(clippy::too_many_arguments)]
    fn confirm_action(
        &self,
        app_rc: &Rc<RefCell<App>>,
        action: PendingConfirmAction,
        heading: &str,
        body: String,
        confirm_label: &str,
        destructive: bool,
        reply: Option<SyncSender<Response>>,
    ) -> bool {
        App::show_window(app_rc);
        let Some(parent) = ui_window() else {
            return false;
        };
        let dialog = adw::AlertDialog::builder()
            .heading(heading)
            .body(body)
            .build();
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("confirm", confirm_label);
        dialog.set_response_appearance(
            "confirm",
            if destructive {
                adw::ResponseAppearance::Destructive
            } else {
                adw::ResponseAppearance::Suggested
            },
        );
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let id = NEXT_CONFIRM_ID.with(|cell| {
            let id = cell.get();
            cell.set(id.wrapping_add(1));
            id
        });
        PENDING_CONFIRM.with(|cell| {
            *cell.borrow_mut() = Some(PendingConfirm {
                id,
                dialog: dialog.clone(),
                reply,
                action,
            })
        });
        let app_rc_cb = app_rc.clone();
        dialog.choose(Some(&parent), None::<&gio::Cancellable>, move |choice| {
            let pending = PENDING_CONFIRM.with(|cell| {
                let mut slot = cell.borrow_mut();
                if slot.as_ref().is_some_and(|pending| pending.id == id) {
                    slot.take()
                } else {
                    None
                }
            });
            let Some(pending) = pending else {
                return;
            };
            if choice.as_str() == "confirm" {
                let res = match pending.action {
                    PendingConfirmAction::StartStream => app_rc_cb.borrow_mut().start_stream_now(),
                    PendingConfirmAction::StopStream => app_rc_cb.borrow_mut().stop_stream_now(),
                    PendingConfirmAction::Quit => {
                        app_rc_cb.borrow_mut().shutdown();
                        Ok("Camerino stopped".to_string())
                    }
                    PendingConfirmAction::RemoveScene(id) => app_rc_cb
                        .borrow_mut()
                        .remove_scene(&id)
                        .map(|_| String::new()),
                    PendingConfirmAction::RemoveSource(id) => {
                        app_rc_cb.borrow_mut().remove_source(&id);
                        Ok(String::new())
                    }
                };
                if let Err(e) = &res {
                    camerino_host::app::report_ui_error(&app_rc_cb, e);
                }
                if let Some(tx) = pending.reply {
                    let resp = match res {
                        Ok(msg) => Response::ok(msg),
                        Err(e) => Response::err(e),
                    };
                    let _ = tx.send(resp);
                }
            } else if let Some(tx) = pending.reply {
                let _ = tx.send(Response::err(pending.action.cancelled_message()));
            }
        });
        true
    }

    fn cancel_confirmation(&self) {
        let pending = PENDING_CONFIRM.with(|cell| cell.borrow_mut().take());
        let Some(pending) = pending else {
            return;
        };
        if let Some(tx) = pending.reply {
            let _ = tx.send(Response::err(pending.action.cancelled_message()));
        }
        let dialog = pending.dialog;
        glib::idle_add_local_once(move || {
            dialog.force_close();
        });
    }

    fn quit(&self) {
        MAIN_LOOP.with(|cell| {
            if let Some(loop_) = cell.borrow().as_ref() {
                loop_.quit();
            }
        });
        APPLICATION.with(|cell| {
            if let Some(application) = cell.borrow().as_ref() {
                application.quit();
            }
        });
    }
}

pub fn gui_bridge(application: adw::Application, main_loop: glib::MainLoop) -> Rc<dyn GuiBridge> {
    APPLICATION.with(|cell| *cell.borrow_mut() = Some(application));
    MAIN_LOOP.with(|cell| *cell.borrow_mut() = Some(main_loop));
    Rc::new(GuiBridgeImpl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_color_parse_and_canonical_format_roundtrip() {
        assert!(parse_hex_color_rgba("").is_none());
        assert!(parse_hex_color_rgba("#fff").is_none());
        assert!(parse_hex_color_rgba("red").is_none());
        assert!(parse_hex_color_rgba("#12345g").is_none());
        assert!(parse_hex_color_rgba("#1234567").is_none());

        let opaque = parse_hex_color_rgba("#204A87").unwrap();
        assert_eq!(format_hex_color(&opaque), "#204a87");
        let no_hash = parse_hex_color_rgba(" 204A87 ").unwrap();
        assert_eq!(format_hex_color(&no_hash), "#204a87");
        let translucent = parse_hex_color_rgba("#11223380").unwrap();
        assert_eq!(format_hex_color(&translucent), "#11223380");
        let opaque_alpha = parse_hex_color_rgba("#112233ff").unwrap();
        assert_eq!(format_hex_color(&opaque_alpha), "#112233");
    }

    #[test]
    fn preview_fps_upper_bound_follows_monitor_refresh() {
        assert_eq!(max_configurable_preview_fps(60_000), 60);
        assert_eq!(max_configurable_preview_fps(59_940), 60);
        assert_eq!(max_configurable_preview_fps(143_981), 144);
        assert_eq!(max_configurable_preview_fps(0), 60);
        assert_eq!(max_configurable_preview_fps(500), 1);
    }

    #[test]
    fn transform_handles_hit_test_the_nearest_handle() {
        let rect = bounds::Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 100.0,
        };
        assert_eq!(
            hit_test_handle(rect, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0),
            Some(ResizeHandle::TopLeft)
        );
        assert_eq!(
            hit_test_handle(rect, 1.0, 0.0, 0.0, 100.0, 0.0, 0.0),
            Some(ResizeHandle::Top)
        );
        assert_eq!(
            hit_test_handle(rect, 1.0, 0.0, 0.0, 199.0, 49.0, 0.0),
            Some(ResizeHandle::Right)
        );
        assert_eq!(
            hit_test_handle(rect, 1.0, 0.0, 0.0, 200.0, 99.0, 0.0),
            Some(ResizeHandle::BottomRight)
        );
        assert_eq!(hit_test_handle(rect, 1.0, 0.0, 0.0, 100.0, 50.0, 0.0), None);
    }

    #[test]
    fn rotated_handles_hit_test_positions_and_cursors_follow_rotation() {
        let rect = bounds::Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 100.0,
        };
        assert_eq!(
            hit_test_handle(rect, 1.0, 0.0, 0.0, 100.0, 150.0, 90.0),
            Some(ResizeHandle::Right)
        );
        assert_eq!(
            hit_test_handle(rect, 1.0, 0.0, 0.0, 150.0, 50.0, 90.0),
            Some(ResizeHandle::Top)
        );
        assert_eq!(hit_test_handle(rect, 1.0, 0.0, 0.0, 100.0, 0.0, 90.0), None);
        assert_eq!(handle_cursor_name(ResizeHandle::Right, 90.0), "ns-resize");
        assert_eq!(handle_cursor_name(ResizeHandle::Top, 90.0), "ew-resize");
        assert_eq!(
            handle_cursor_name(ResizeHandle::TopRight, 90.0),
            "nwse-resize"
        );
        assert_eq!(
            handle_cursor_name(ResizeHandle::TopLeft, 90.0),
            "nesw-resize"
        );
        let (rx, ry) = rotate_handle_screen_point(rect, 1.0, 0.0, 0.0, 90.0);
        assert!((rx - 174.0).abs() < 1e-3 && (ry - 50.0).abs() < 1e-3);
        let (rx, ry) = rotate_handle_screen_point(rect, 1.0, 0.0, 0.0, 0.0);
        assert!((rx - 100.0).abs() < 1e-3 && (ry + 24.0).abs() < 1e-3);
    }

    #[test]
    fn active_resize_handle_follows_the_pointer_after_flipping() {
        let orig = bounds::Rect {
            x: 100.0,
            y: 100.0,
            w: 200.0,
            h: 100.0,
        };
        let flipped = bounds::Rect {
            x: 50.0,
            y: 100.0,
            w: 50.0,
            h: 100.0,
        };
        assert_eq!(
            effective_resize_handle(orig, flipped, ResizeHandle::Right),
            ResizeHandle::Left
        );
        let flipped_left = bounds::Rect {
            x: 300.0,
            y: 100.0,
            w: 50.0,
            h: 100.0,
        };
        assert_eq!(
            effective_resize_handle(orig, flipped_left, ResizeHandle::Left),
            ResizeHandle::Right
        );
        let flipped_corner = bounds::Rect {
            x: 50.0,
            y: 50.0,
            w: 50.0,
            h: 50.0,
        };
        assert_eq!(
            effective_resize_handle(orig, flipped_corner, ResizeHandle::BottomRight),
            ResizeHandle::TopLeft
        );
        assert_eq!(
            effective_resize_handle(orig, orig, ResizeHandle::BottomLeft),
            ResizeHandle::BottomLeft
        );
    }
}
