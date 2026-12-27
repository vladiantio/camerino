mod preview_snap;

use crate::preview_snap::{PreviewRect, SnappedPreview};
use camerino_capture::v4l2 as camera_v4l2;
use camerino_engine::{ExportedPreview, PreviewExportError};
use camerino_host::app::{
    default_duplicate_scene_name, default_new_scene_name, outputs_active, unique_source_name,
    validate_scene_name, App, PendingStreamAction,
};
use camerino_host::gui_bridge::GuiBridge;
use camerino_host::ipc::Response;
use camerino_host::secrets;
use camerino_model::bounds;
use camerino_model::config::{
    self, lookahead_bounds, max_b_frames, AudioChannelKind, BoundsMode, CameraFormat, ColorRange,
    ColorSpace, EncoderAq, EncoderCodec, EncoderConfig, EncoderMultipass, EncoderOutput,
    EncoderPreset, EncoderProfile, EncoderTune, FilterConfig, GlobalConfig, HorizontalAlign,
    ScaleFilter, ShadowConfig, ShadowKind, SourceKind, SourcePlacement, StrokeAlign, VerticalAlign,
    WindowClose, MAX_X264_THREADS,
};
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
    dialog: adw::AlertDialog,
    reply: Option<SyncSender<Response>>,
    action: PendingStreamAction,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    static APPLICATION: RefCell<Option<adw::Application>> = const { RefCell::new(None) };
    static MAIN_LOOP: RefCell<Option<glib::MainLoop>> = const { RefCell::new(None) };
    static PENDING_CONFIRM: RefCell<Option<PendingConfirm>> = const { RefCell::new(None) };
}

fn take_ui() -> Option<Ui> {
    UI.with(|cell| cell.borrow_mut().take())
}

fn put_ui(ui: Ui) {
    UI.with(|cell| *cell.borrow_mut() = Some(ui));
}

fn ui_monitor_refresh_mhz() -> i32 {
    UI.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|ui| ui.monitor_refresh_mhz)
            .unwrap_or(0)
    })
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
    Resize,
}

/// Pointer movement in screen pixels required before a press becomes a drag.
const DRAG_START_DISTANCE_PX: f64 = 4.0;

struct DragState {
    active: bool,
    dragging: bool,
    mode: DragMode,
    source_id: Option<String>,
    start_widget: (f64, f64),
    start_canvas: (f32, f32),
    orig: (f32, f32, f32, f32),
    last_canvas: (f32, f32),
    last_ctrl: bool,
    guides: camerino_model::snapping::SnapGuides,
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
            last_canvas: (0.0, 0.0),
            last_ctrl: false,
            guides: camerino_model::snapping::SnapGuides::default(),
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
    primary_status_slot: gtk4::Box,
    metric_fps: StatusIndicator,
    metric_gpu: StatusIndicator,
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
    inspector_box: gtk4::Box,
    mixer_box: gtk4::Box,
    mixer_vus: Rc<RefCell<HashMap<String, Rc<Cell<f32>>>>>,
    pub toast_overlay: adw::ToastOverlay,
    syncing_lists: Rc<Cell<bool>>,
    syncing_toggle: Rc<Cell<bool>>,
    syncing_preview_toggle: Rc<Cell<bool>>,
    syncing_transition: Rc<Cell<bool>>,
    transition_tick_active: Rc<Cell<bool>>,
    drag_state: Rc<RefCell<DragState>>,
    inspector_status: Rc<RefCell<Option<(String, gtk4::Label)>>>,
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
    monitor_refresh_mhz: i32,
    dmabuf_disabled: bool,
    dmabuf_warned: bool,
    last_meter_tick: Instant,
    last_slow_tick: Instant,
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

fn source_icon_name(kind: &SourceKind) -> &'static str {
    match kind {
        SourceKind::SolidColor { .. } => "applications-graphics-symbolic",
        SourceKind::Text { .. } => "text-x-generic-symbolic",
        SourceKind::Image { .. } => "image-x-generic-symbolic",
        SourceKind::Media { .. } => "video-x-generic-symbolic",
        SourceKind::Browser { .. } => "web-browser-symbolic",
        SourceKind::Monitor { .. } => "video-display-symbolic",
        SourceKind::Window { .. } => "window-new-symbolic",
        SourceKind::Camera { .. } => "camera-web-symbolic",
        SourceKind::AudioInput { .. } => "audio-input-microphone-symbolic",
        SourceKind::AudioOutput { .. } => "audio-speakers-symbolic",
    }
}

fn rebuild_lists(ui: &Ui, app_rc: &Rc<RefCell<App>>) {
    let (profile, preview_id, program_id, selected_source_now) = {
        let app = app_rc.borrow();
        (
            app.profile.clone(),
            app.engine.preview_scene_id.clone(),
            app.engine.program_scene_id.clone(),
            app.selected_source_id.clone(),
        )
    };
    let editor_scene_id = preview_id.clone();
    let selected_scene = editor_scene_id.clone();

    ui.syncing_lists.set(true);
    // Scenes list
    ui.scenes_list.remove_all();
    let mut scene_ids = Vec::new();
    for scene in &profile.scenes {
        let row = gtk4::ListBoxRow::new();
        let label = gtk4::Label::new(Some(&scene.name));
        label.set_xalign(0.0);
        label.set_margin_top(6);
        label.set_margin_bottom(6);
        label.set_margin_start(8);
        label.set_margin_end(8);
        row.set_child(Some(&label));
        ui.scenes_list.append(&row);
        scene_ids.push(scene.id.clone());
        if scene.id == selected_scene {
            ui.scenes_list.select_row(Some(&row));
        }
    }
    *ui.scene_ids.borrow_mut() = scene_ids;

    // Sources list: placements of the edited scene (topmost layer first)
    ui.sources_list.remove_all();
    let mut source_ids = Vec::new();
    if let Some(scene) = profile.scene(&editor_scene_id) {
        for placement in scene.placements.iter().rev() {
            let Some(src) = profile.source(&placement.source_id) else {
                continue;
            };
            let row = gtk4::ListBoxRow::new();
            let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            row_box.set_margin_top(3);
            row_box.set_margin_bottom(3);
            row_box.set_margin_start(8);
            row_box.set_margin_end(8);
            let is_audio = src.kind.is_audio();
            let icon = gtk4::Image::from_icon_name(source_icon_name(&src.kind));
            icon.set_pixel_size(16);
            icon.set_valign(gtk4::Align::Center);
            if !placement.visible {
                icon.add_css_class("dim-label");
            }
            row_box.append(&icon);
            let label = gtk4::Label::new(Some(&src.name));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            if !placement.visible {
                label.add_css_class("dim-label");
            }
            row_box.append(&label);
            if is_audio {
                let speaker_btn = gtk4::Button::from_icon_name(if placement.visible {
                    "audio-volume-high-symbolic"
                } else {
                    "audio-volume-muted-symbolic"
                });
                speaker_btn.add_css_class("flat");
                speaker_btn.add_css_class("source-row-button");
                speaker_btn.set_valign(gtk4::Align::Center);
                speaker_btn.set_tooltip_text(Some(if placement.visible {
                    "Mute audio in this scene"
                } else {
                    "Unmute audio in this scene"
                }));
                {
                    let app_rc = app_rc.clone();
                    let id = src.id.clone();
                    speaker_btn.connect_clicked(move |_| {
                        let mut app = app_rc.borrow_mut();
                        if update_placement(&mut app, &id, |p| p.visible = !p.visible) {
                            app.commit_profile("Toggle Source Audio");
                        }
                    });
                }
                row_box.append(&speaker_btn);
            } else {
                let lock_btn = gtk4::Button::from_icon_name(if placement.locked {
                    "changes-prevent-symbolic"
                } else {
                    "changes-allow-symbolic"
                });
                lock_btn.add_css_class("flat");
                lock_btn.add_css_class("source-row-button");
                lock_btn.set_valign(gtk4::Align::Center);
                lock_btn.set_tooltip_text(Some(if placement.locked {
                    "Unlock source"
                } else {
                    "Lock source"
                }));
                {
                    let app_rc = app_rc.clone();
                    let id = src.id.clone();
                    lock_btn.connect_clicked(move |_| {
                        let mut app = app_rc.borrow_mut();
                        if update_placement(&mut app, &id, |p| p.locked = !p.locked) {
                            app.commit_profile("Toggle Source Lock");
                        }
                    });
                }
                let eye_btn = gtk4::Button::from_icon_name(if placement.visible {
                    "view-reveal-symbolic"
                } else {
                    "view-conceal-symbolic"
                });
                eye_btn.add_css_class("flat");
                eye_btn.add_css_class("source-row-button");
                eye_btn.set_valign(gtk4::Align::Center);
                eye_btn.set_tooltip_text(Some(if placement.visible {
                    "Hide source"
                } else {
                    "Show source"
                }));
                {
                    let app_rc = app_rc.clone();
                    let id = src.id.clone();
                    eye_btn.connect_clicked(move |_| {
                        let mut app = app_rc.borrow_mut();
                        if update_placement(&mut app, &id, |p| p.visible = !p.visible) {
                            app.commit_profile("Toggle Source Visibility");
                        }
                    });
                }
                row_box.append(&lock_btn);
                row_box.append(&eye_btn);
            }
            row.set_child(Some(&row_box));
            ui.sources_list.append(&row);
            source_ids.push(src.id.clone());
            if selected_source_now.as_deref() == Some(src.id.as_str()) {
                ui.sources_list.select_row(Some(&row));
            }
        }
    }
    *ui.source_ids.borrow_mut() = source_ids;
    ui.syncing_lists.set(false);

    // Update title of preview/program panes
    let preview_name = profile
        .scene(&preview_id)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    let program_name = profile
        .scene(&program_id)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    if profile.studio_mode {
        ui.preview_title
            .set_text(&format!("Preview — {preview_name}"));
    } else {
        ui.preview_title
            .set_text(&format!("Canvas — {preview_name}"));
    }
    ui.program_title
        .set_text(&format!("Program — {program_name}"));
}

fn rebuild_mixer(ui: &Ui, app_rc: &Rc<RefCell<App>>) {
    clear_box(&ui.mixer_box);
    let (channels, master_volume, master_muted, channel_states) = {
        let app = app_rc.borrow();
        let channels = app.profile.audio_channels.clone();
        let states: HashMap<String, (bool, String)> = channels
            .iter()
            .map(|ch| {
                let active = app.engine.audio.channel_active_in_program(&ch.id);
                let status = if matches!(
                    ch.kind,
                    AudioChannelKind::AudioInput | AudioChannelKind::AudioOutput
                ) {
                    app.engine
                        .audio
                        .device_status(&ch.id)
                        .unwrap_or_else(|| "Device unavailable".to_string())
                } else {
                    String::new()
                };
                (ch.id.clone(), (active, status))
            })
            .collect();
        (
            channels,
            app.profile.master_volume,
            app.profile.master_muted,
            states,
        )
    };
    let mut vus: HashMap<String, Rc<Cell<f32>>> = HashMap::new();

    for ch in &channels {
        let id = ch.id.clone();
        let strip = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        strip.set_size_request(150, -1);
        let name = gtk4::Label::new(Some(&ch.name));
        name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        name.add_css_class("heading");
        strip.append(&name);
        let is_device_source = matches!(
            ch.kind,
            AudioChannelKind::AudioInput | AudioChannelKind::AudioOutput
        );
        let (active_in_program, device_status) = channel_states
            .get(&id)
            .cloned()
            .unwrap_or((true, String::new()));
        if is_device_source && !active_in_program {
            strip.set_opacity(0.62);
            name.add_css_class("dim-label");
            let inactive = gtk4::Label::new(Some("Not in Program"));
            inactive.set_xalign(0.0);
            inactive.add_css_class("dim-label");
            inactive.add_css_class("caption");
            strip.append(&inactive);
        }
        if is_device_source && !device_status.is_empty() && device_status != "Capturing" {
            let status_label = gtk4::Label::new(Some(&device_status));
            status_label.set_xalign(0.0);
            status_label.set_wrap(true);
            status_label.add_css_class("field-error");
            status_label.add_css_class("caption");
            strip.append(&status_label);
        }

        let level = Rc::new(Cell::new(0.0f32));
        vus.insert(id.clone(), level.clone());
        let vu = build_vu_meter(level.clone());
        strip.append(&vu);

        let volume = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 0.01);
        volume.set_draw_value(false);
        volume.set_value(ch.volume as f64);
        volume.set_hexpand(true);
        strip.append(&volume);

        let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let mute = gtk4::ToggleButton::with_label("Mute");
        mute.set_active(ch.muted);
        mute.set_tooltip_text(Some("Mute channel"));
        let monitor = gtk4::ToggleButton::with_label("Mon");
        monitor.set_active(ch.monitor);
        monitor.set_tooltip_text(Some("Monitor this channel"));
        let filters = gtk4::Button::with_label("Filters");
        btn_row.append(&mute);
        btn_row.append(&monitor);
        btn_row.append(&filters);
        if !is_device_source {
            let remove = gtk4::Button::from_icon_name("user-trash-symbolic");
            remove.set_tooltip_text(Some("Remove channel"));
            btn_row.append(&remove);
            let app_rc = app_rc.clone();
            let id = id.clone();
            remove.connect_clicked(move |_| {
                app_rc.borrow_mut().remove_audio_channel(&id);
            });
        }
        strip.append(&btn_row);

        break_coalesce_on_focus_leave(&volume, app_rc);
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            volume.connect_value_changed(move |s| {
                let v = s.value() as f32;
                {
                    let mut app = app_rc.borrow_mut();
                    if let Some(ch) = app.profile.audio_channels.iter_mut().find(|c| c.id == id) {
                        ch.volume = v;
                    }
                    let key = format!("channel-volume:{id}");
                    app.apply_live("Change Channel Volume", Some(&key));
                }
            });
        }
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            mute.connect_toggled(move |b| {
                let mut app = app_rc.borrow_mut();
                if let Some(ch) = app.profile.audio_channels.iter_mut().find(|c| c.id == id) {
                    ch.muted = b.is_active();
                }
                app.apply_live("Toggle Channel Mute", None);
            });
        }
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            monitor.connect_toggled(move |b| {
                let mut app = app_rc.borrow_mut();
                if let Some(ch) = app.profile.audio_channels.iter_mut().find(|c| c.id == id) {
                    ch.monitor = b.is_active();
                }
                app.apply_live("Toggle Channel Monitoring", None);
            });
        }
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            filters.connect_clicked(move |_| {
                open_filters_dialog(&app_rc, &id);
            });
        }
        ui.mixer_box.append(&strip);
    }

    // Master strip
    let strip = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    strip.set_size_request(150, -1);
    let name = gtk4::Label::new(Some("Master"));
    name.add_css_class("heading");
    strip.append(&name);
    let level = Rc::new(Cell::new(0.0f32));
    vus.insert("__master__".to_string(), level.clone());
    let vu = build_vu_meter(level.clone());
    strip.append(&vu);
    let volume = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 0.01);
    volume.set_draw_value(false);
    volume.set_value(master_volume as f64);
    strip.append(&volume);
    let mute = gtk4::ToggleButton::with_label("Mute");
    mute.set_active(master_muted);
    strip.append(&mute);
    break_coalesce_on_focus_leave(&volume, app_rc);
    {
        let app_rc = app_rc.clone();
        volume.connect_value_changed(move |s| {
            let v = s.value() as f32;
            {
                let mut app = app_rc.borrow_mut();
                app.profile.master_volume = v;
                app.apply_live("Change Master Volume", Some("master-volume"));
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        mute.connect_toggled(move |b| {
            let mut app = app_rc.borrow_mut();
            app.profile.master_muted = b.is_active();
            app.apply_live("Toggle Master Mute", None);
        });
    }
    ui.mixer_box.append(&strip);
    *ui.mixer_vus.borrow_mut() = vus;
}

fn build_vu_meter(level: Rc<Cell<f32>>) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_content_height(14);
    area.set_hexpand(true);
    area.set_draw_func(move |_, cr, w, h| {
        let w = w as f64;
        let h = h as f64;
        cr.set_source_rgb(0.14, 0.16, 0.20);
        cr.rectangle(0.0, 0.0, w, h);
        let _ = cr.fill();
        let lv = level.get().clamp(0.0, 1.0) as f64;
        let lv = (lv * 1.6).min(1.0);
        cr.set_source_rgb(0.20, 0.78, 0.42);
        cr.rectangle(0.0, 0.0, w * lv, h);
        let _ = cr.fill();
        if lv > 0.75 {
            cr.set_source_rgb(0.95, 0.75, 0.20);
            cr.rectangle(w * 0.75, 0.0, w * (lv - 0.75), h);
            let _ = cr.fill();
        }
        if lv > 0.93 {
            cr.set_source_rgb(0.95, 0.30, 0.30);
            cr.rectangle(w * 0.93, 0.0, w * (lv - 0.93), h);
            let _ = cr.fill();
        }
    });
    area
}

fn helper_grid() -> gtk4::Grid {
    let grid = gtk4::Grid::new();
    grid.set_row_spacing(6);
    grid.set_column_spacing(8);
    grid
}

fn attach_row(grid: &gtk4::Grid, row: i32, label: &str, widget: &impl IsA<gtk4::Widget>) {
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_xalign(0.0);
    lbl.add_css_class("dim-label");
    grid.attach(&lbl, 0, row, 1, 1);
    widget.set_hexpand(true);
    grid.attach(widget, 1, row, 1, 1);
}

fn parse_hex_color_rgba(text: &str) -> Option<gtk4::gdk::RGBA> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if digits.len() != 6 && digits.len() != 8 {
        return None;
    }
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&digits[range], 16).ok();
    let r = channel(0..2)?;
    let g = channel(2..4)?;
    let b = channel(4..6)?;
    let a = if digits.len() == 8 {
        channel(6..8)?
    } else {
        255
    };
    Some(rgba_from_rgb([r, g, b, a]))
}

fn rgba_from_rgb([r, g, b, a]: [u8; 4]) -> gtk4::gdk::RGBA {
    gtk4::gdk::RGBA::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        f32::from(a) / 255.0,
    )
}

fn format_hex_color(color: &gtk4::gdk::RGBA) -> String {
    fn byte(value: f32) -> u8 {
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    }
    let r = byte(color.red());
    let g = byte(color.green());
    let b = byte(color.blue());
    let a = byte(color.alpha());
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

type ColorApply = Rc<dyn Fn(&str, bool)>;

/// Pair of a native GTK color picker button and an editable hex Entry that stay
/// synchronized. `apply` receives the canonical lowercase hex color and whether the
/// change should start a discrete Undo step (picker confirmation) or coalesce (typing).
fn color_picker_field<F>(
    initial: &str,
    button_tooltip: &str,
    sensitive: bool,
    app_rc: &Rc<RefCell<App>>,
    apply: F,
) -> gtk4::Box
where
    F: Fn(&mut App, &str, bool) + 'static,
{
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let dialog = gtk4::ColorDialog::builder()
        .title("Choose Color")
        .modal(true)
        .with_alpha(true)
        .build();
    let button = gtk4::ColorDialogButton::new(Some(dialog));
    button.set_tooltip_text(Some(button_tooltip));
    button.set_sensitive(sensitive);
    button.set_valign(gtk4::Align::Center);
    let entry = gtk4::Entry::new();
    entry.set_text(initial);
    entry.set_placeholder_text(Some("#RRGGBB"));
    entry.set_tooltip_text(Some("Hex color (#RRGGBB or #RRGGBBAA)"));
    entry.set_hexpand(true);
    entry.set_sensitive(sensitive);
    row.append(&button);
    row.append(&entry);

    let parsed_initial = parse_hex_color_rgba(initial);
    let initial_valid = parsed_initial.is_some();
    let initial_rgba = parsed_initial
        .unwrap_or_else(|| rgba_from_rgb(camerino_render::render_util::color_to_rgb(initial)));
    button.set_rgba(&initial_rgba);
    if !initial_valid {
        entry.add_css_class("field-error");
    }

    let syncing_entry = Rc::new(Cell::new(false));
    let setting_swatch = Rc::new(Cell::new(false));
    let edited = Rc::new(Cell::new(false));
    let stored = Rc::new(RefCell::new(initial.to_string()));

    let apply_color: ColorApply = {
        let app_rc = app_rc.clone();
        let stored = stored.clone();
        Rc::new(move |color: &str, discrete: bool| {
            if stored.borrow().as_str() == color {
                return;
            }
            let mut app = app_rc.borrow_mut();
            apply(&mut app, color, discrete);
            *stored.borrow_mut() = color.to_string();
        })
    };

    {
        let syncing_entry = syncing_entry.clone();
        let setting_swatch = setting_swatch.clone();
        let edited = edited.clone();
        let button = button.clone();
        let apply_color = apply_color.clone();
        entry.connect_changed(move |entry| {
            if syncing_entry.get() {
                return;
            }
            edited.set(true);
            let text = entry.text();
            match parse_hex_color_rgba(&text) {
                Some(rgba) => {
                    entry.remove_css_class("field-error");
                    setting_swatch.set(true);
                    button.set_rgba(&rgba);
                    setting_swatch.set(false);
                    let canonical = format_hex_color(&rgba);
                    apply_color(&canonical, false);
                }
                None => {
                    entry.add_css_class("field-error");
                }
            }
        });
    }

    {
        let syncing_entry = syncing_entry.clone();
        let setting_swatch = setting_swatch.clone();
        let edited = edited.clone();
        let entry = entry.clone();
        let apply_color = apply_color.clone();
        button.connect_rgba_notify(move |button| {
            if setting_swatch.get() {
                return;
            }
            let canonical = format_hex_color(&button.rgba());
            syncing_entry.set(true);
            entry.set_text(&canonical);
            entry.remove_css_class("field-error");
            syncing_entry.set(false);
            edited.set(false);
            apply_color(&canonical, true);
        });
    }

    let finish_entry: Rc<dyn Fn()> = {
        let entry = entry.clone();
        let syncing_entry = syncing_entry.clone();
        let edited = edited.clone();
        let stored = stored.clone();
        Rc::new(move || {
            if !edited.replace(false) {
                return;
            }
            let text = entry.text();
            match parse_hex_color_rgba(&text) {
                Some(rgba) => {
                    let canonical = format_hex_color(&rgba);
                    syncing_entry.set(true);
                    entry.set_text(&canonical);
                    syncing_entry.set(false);
                    entry.remove_css_class("field-error");
                }
                None => {
                    let restore = stored.borrow().clone();
                    syncing_entry.set(true);
                    entry.set_text(&restore);
                    syncing_entry.set(false);
                    if parse_hex_color_rgba(&restore).is_none() {
                        entry.add_css_class("field-error");
                    } else {
                        entry.remove_css_class("field-error");
                    }
                }
            }
        })
    };
    {
        let finish_entry = finish_entry.clone();
        entry.connect_activate(move |_| finish_entry());
    }
    {
        let finish_entry = finish_entry.clone();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_leave(move |_| finish_entry());
        entry.add_controller(focus);
    }
    break_coalesce_on_focus_leave(&entry, app_rc);
    row
}

fn spin_new(min: f64, max: f64, step: f64, digits: u32) -> gtk4::SpinButton {
    let s = gtk4::SpinButton::with_range(min, max, step);
    s.set_digits(digits);
    s.set_numeric(true);
    s
}

fn clamped_spin_value(value: f32, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        (value as f64).clamp(min, max)
    } else {
        fallback
    }
}

struct EncoderControlState {
    presets: Vec<EncoderPreset>,
    tunes: Vec<EncoderTune>,
    profiles: Vec<EncoderProfile>,
    multipasses: Vec<EncoderMultipass>,
    aqs: Vec<EncoderAq>,
}

#[derive(Clone)]
struct EncoderControls {
    preset: gtk4::DropDown,
    tune: gtk4::DropDown,
    encoder_profile: gtk4::DropDown,
    b_frames: gtk4::SpinButton,
    multipass: gtk4::DropDown,
    multipass_label: gtk4::Label,
    lookahead: gtk4::SpinButton,
    lookahead_label: gtk4::Label,
    aq: gtk4::DropDown,
    x264_threads: gtk4::SpinButton,
    x264_threads_label: gtk4::Label,
    state: Rc<RefCell<EncoderControlState>>,
}

fn dropdown_from_options<T: Copy>(options: &[T], label: fn(T) -> &'static str) -> gtk4::DropDown {
    let labels: Vec<&str> = options.iter().map(|value| label(*value)).collect();
    gtk4::DropDown::from_strings(&labels)
}

fn set_dropdown_options<T: Copy + PartialEq>(
    dropdown: &gtk4::DropDown,
    current: &mut Vec<T>,
    options: &[T],
    label: fn(T) -> &'static str,
    selected: T,
) {
    *current = options.to_vec();
    let labels: Vec<&str> = options.iter().map(|value| label(*value)).collect();
    let list = gtk4::StringList::new(&labels);
    dropdown.set_model(Some(&list));
    let index = options
        .iter()
        .position(|value| *value == selected)
        .unwrap_or(0);
    dropdown.set_selected(index as u32);
}

impl EncoderControls {
    fn new(codec: EncoderCodec, output: EncoderOutput, config: &EncoderConfig) -> Self {
        let presets = EncoderPreset::options(codec);
        let tunes = EncoderTune::options(codec);
        let profiles = EncoderProfile::options(codec);
        let multipasses = EncoderMultipass::options(codec);
        let aqs = EncoderAq::options(codec);
        let (la_min, la_max) = lookahead_bounds(codec);
        let multipass_label = gtk4::Label::new(Some("Multipass"));
        multipass_label.set_xalign(0.0);
        multipass_label.add_css_class("dim-label");
        let lookahead_label = gtk4::Label::new(Some("Look-ahead (frames)"));
        lookahead_label.set_xalign(0.0);
        lookahead_label.add_css_class("dim-label");
        let x264_threads_label = gtk4::Label::new(Some("Threads (0 = auto)"));
        x264_threads_label.set_xalign(0.0);
        x264_threads_label.add_css_class("dim-label");
        let controls = Self {
            preset: dropdown_from_options(presets, |p| p.label()),
            tune: dropdown_from_options(tunes, |t| t.label()),
            encoder_profile: dropdown_from_options(profiles, |p| p.label()),
            b_frames: spin_new(0.0, max_b_frames(codec) as f64, 1.0, 0),
            multipass: dropdown_from_options(multipasses, |m| m.label()),
            multipass_label,
            lookahead: spin_new(la_min as f64, la_max as f64, 1.0, 0),
            lookahead_label,
            aq: dropdown_from_options(aqs, |a| a.label()),
            x264_threads: spin_new(0.0, MAX_X264_THREADS as f64, 1.0, 0),
            x264_threads_label,
            state: Rc::new(RefCell::new(EncoderControlState {
                presets: presets.to_vec(),
                tunes: tunes.to_vec(),
                profiles: profiles.to_vec(),
                multipasses: multipasses.to_vec(),
                aqs: aqs.to_vec(),
            })),
        };
        controls.set_from_config(codec, output, config);
        controls
    }

    fn set_from_config(&self, codec: EncoderCodec, output: EncoderOutput, config: &EncoderConfig) {
        let resolved = config.resolved(codec, output);
        let mut state = self.state.borrow_mut();
        set_dropdown_options(
            &self.preset,
            &mut state.presets,
            EncoderPreset::options(codec),
            |p| p.label(),
            resolved.preset,
        );
        set_dropdown_options(
            &self.tune,
            &mut state.tunes,
            EncoderTune::options(codec),
            |t| t.label(),
            resolved.tune,
        );
        set_dropdown_options(
            &self.encoder_profile,
            &mut state.profiles,
            EncoderProfile::options(codec),
            |p| p.label(),
            resolved.encoder_profile,
        );
        let bf_max = max_b_frames(codec);
        self.b_frames.set_range(0.0, bf_max as f64);
        self.b_frames.set_value(resolved.b_frames as f64);
        self.b_frames.set_sensitive(bf_max > 0);
        if codec.is_nvenc() {
            set_dropdown_options(
                &self.multipass,
                &mut state.multipasses,
                EncoderMultipass::options(codec),
                |m| m.label(),
                resolved.multipass,
            );
            self.multipass.set_sensitive(true);
            self.multipass_label.set_sensitive(true);
        } else {
            state.multipasses = vec![EncoderMultipass::Disabled];
            let list = gtk4::StringList::new(&["Not applicable"]);
            self.multipass.set_model(Some(&list));
            self.multipass.set_selected(0);
            self.multipass.set_sensitive(false);
            self.multipass_label.set_sensitive(false);
        }
        let (la_min, la_max) = lookahead_bounds(codec);
        self.lookahead.set_range(la_min as f64, la_max as f64);
        self.lookahead.set_value(resolved.lookahead as f64);
        self.lookahead_label
            .set_text(if codec == EncoderCodec::LibX264 {
                "Look-ahead (frames, -1 = auto)"
            } else {
                "Look-ahead (frames)"
            });
        set_dropdown_options(
            &self.aq,
            &mut state.aqs,
            EncoderAq::options(codec),
            |a| a.label(),
            resolved.aq,
        );
        let x264_visible = codec == EncoderCodec::LibX264;
        self.x264_threads
            .set_value(config.x264_threads.unwrap_or(0) as f64);
        self.x264_threads.set_visible(x264_visible);
        self.x264_threads_label.set_visible(x264_visible);
    }

    fn current_config(&self) -> EncoderConfig {
        let state = self.state.borrow();
        let preset = state
            .presets
            .get(self.preset.selected() as usize)
            .copied()
            .unwrap_or(EncoderPreset::P4);
        let tune = state
            .tunes
            .get(self.tune.selected() as usize)
            .copied()
            .unwrap_or(EncoderTune::None);
        let encoder_profile = state
            .profiles
            .get(self.encoder_profile.selected() as usize)
            .copied()
            .unwrap_or(EncoderProfile::Auto);
        let multipass = state
            .multipasses
            .get(self.multipass.selected() as usize)
            .copied()
            .unwrap_or(EncoderMultipass::Disabled);
        let aq = state
            .aqs
            .get(self.aq.selected() as usize)
            .copied()
            .unwrap_or(EncoderAq::Off);
        EncoderConfig {
            preset: Some(preset),
            tune: Some(tune),
            encoder_profile: Some(encoder_profile),
            b_frames: Some(self.b_frames.value().round().max(0.0) as u32),
            multipass: Some(multipass),
            lookahead: Some(self.lookahead.value().round() as i32),
            aq: Some(aq),
            x264_threads: Some(
                self.x264_threads
                    .value()
                    .round()
                    .clamp(0.0, MAX_X264_THREADS as f64) as u32,
            ),
            color_space: None,
            color_range: None,
        }
    }

    fn codec_changed(&self, codec: EncoderCodec, output: EncoderOutput) {
        let config = self.current_config();
        self.set_from_config(codec, output, &config);
    }
}

fn encoder_options_expander(
    content: &gtk4::Box,
    codec: EncoderCodec,
    output: EncoderOutput,
    config: &EncoderConfig,
) -> EncoderControls {
    let controls = EncoderControls::new(codec, output, config);
    let expander = gtk4::Expander::new(Some("Encoder options"));
    expander.set_expanded(false);
    let grid = helper_grid();
    grid.set_margin_top(6);
    grid.set_margin_start(12);
    attach_row(&grid, 0, "Preset", &controls.preset);
    attach_row(&grid, 1, "Tune", &controls.tune);
    attach_row(&grid, 2, "Encoder profile", &controls.encoder_profile);
    attach_row(&grid, 3, "B-Frames", &controls.b_frames);
    grid.attach(&controls.multipass_label, 0, 4, 1, 1);
    controls.multipass.set_hexpand(true);
    grid.attach(&controls.multipass, 1, 4, 1, 1);
    grid.attach(&controls.lookahead_label, 0, 5, 1, 1);
    controls.lookahead.set_hexpand(true);
    grid.attach(&controls.lookahead, 1, 5, 1, 1);
    attach_row(&grid, 6, "Adaptive quantization", &controls.aq);
    grid.attach(&controls.x264_threads_label, 0, 7, 1, 1);
    controls.x264_threads.set_hexpand(true);
    grid.attach(&controls.x264_threads, 1, 7, 1, 1);
    expander.set_child(Some(&grid));
    content.append(&expander);
    controls
}

fn refresh_rendered_size_spins(
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    kind: &SourceKind,
    w_spin: &gtk4::SpinButton,
    h_spin: &gtk4::SpinButton,
) {
    let size = {
        let app = app_rc.borrow();
        let scene_id = app.editor_scene_id();
        let Some(placement) = app
            .profile
            .scene(&scene_id)
            .and_then(|scene| scene.placements.iter().find(|p| p.source_id == source_id))
        else {
            return;
        };
        if !placement.bounds_mode.is_active() {
            return;
        }
        let runtime = app.engine.source_dimensions(source_id);
        bounds::rendered_size(placement, kind, runtime)
    };
    if let Some((w, h)) = size {
        w_spin.set_value(w as f64);
        h_spin.set_value(h as f64);
    }
}

fn update_placement(app: &mut App, source_id: &str, f: impl FnOnce(&mut SourcePlacement)) -> bool {
    let scene_id = app.editor_scene_id();
    let mut changed = false;
    if let Some(scene) = app.profile.scene_mut(&scene_id) {
        if let Some(placement) = scene
            .placements
            .iter_mut()
            .find(|p| p.source_id == source_id)
        {
            f(placement);
            changed = true;
        }
    }
    changed
}

fn ctrl_held() -> bool {
    use gtk4::gdk::prelude::DeviceExt;
    gtk4::gdk::Display::default()
        .and_then(|display| display.default_seat())
        .and_then(|seat| seat.pointer())
        .map(|pointer| {
            pointer
                .modifier_state()
                .contains(gtk4::gdk::ModifierType::CONTROL_MASK)
        })
        .unwrap_or(false)
}

fn apply_drag_at(
    app_rc: &Rc<RefCell<App>>,
    drag: &Rc<RefCell<DragState>>,
    area: &gtk4::DrawingArea,
    cx: f32,
    cy: f32,
    ctrl: bool,
) -> bool {
    let (mode, id, start, orig) = {
        let d = drag.borrow();
        if !d.active || !d.dragging || d.mode == DragMode::None {
            return false;
        }
        let Some(id) = d.source_id.clone() else {
            return false;
        };
        (d.mode, id, d.start_canvas, d.orig)
    };
    let mut app = app_rc.borrow_mut();
    if !app.global.preview.enabled || app.engine.transition_active() {
        return false;
    }
    let scene_id = app.editor_scene_id();
    let cw = app.profile.canvas.width as f64;
    let ch = app.profile.canvas.height as f64;
    let aw = area.width() as f64;
    let ah = area.height() as f64;
    let scale = (aw / cw).min(ah / ch).max(1e-6) as f32;
    let snapping_cfg = app.global.snapping.clamped();
    let snap_enabled = snapping_cfg.enabled ^ ctrl;
    let mut placements: Vec<bounds::Rect> = Vec::new();
    let audio_ids: HashSet<String> = app
        .profile
        .sources
        .iter()
        .filter(|source| source.kind.is_audio())
        .map(|source| source.id.clone())
        .collect();
    if snap_enabled && snapping_cfg.snap_to_placements {
        if let Some(scene) = app.profile.scene(&scene_id) {
            for p in &scene.placements {
                if p.source_id != id && p.visible && !audio_ids.contains(&p.source_id) {
                    placements.push(bounds::placement_box(p));
                }
            }
        }
    }
    let dx = cx - start.0;
    let dy = cy - start.1;
    let raw = match mode {
        DragMode::Move => bounds::Rect {
            x: orig.0 + dx,
            y: orig.1 + dy,
            w: orig.2,
            h: orig.3,
        },
        DragMode::Resize => bounds::Rect {
            x: orig.0,
            y: orig.1,
            w: (orig.2 + dx).max(camerino_model::snapping::MIN_SIZE),
            h: (orig.3 + dy).max(camerino_model::snapping::MIN_SIZE),
        },
        DragMode::None => unreachable!(),
    };
    let threshold = snapping_cfg.distance_px as f32 / scale;
    let result = if snap_enabled {
        let snap_mode = match mode {
            DragMode::Resize => camerino_model::snapping::SnapMode::Resize,
            DragMode::Move | DragMode::None => camerino_model::snapping::SnapMode::Move,
        };
        camerino_model::snapping::snap_rect(
            raw,
            snap_mode,
            (cw as f32, ch as f32),
            &placements,
            threshold,
            snapping_cfg.snap_to_canvas,
            snapping_cfg.snap_to_placements,
        )
    } else {
        camerino_model::snapping::SnapResult {
            rect: raw,
            guides: camerino_model::snapping::SnapGuides::default(),
        }
    };
    let changed = match mode {
        DragMode::Move => update_placement(&mut app, &id, |p| {
            p.x = result.rect.x;
            p.y = result.rect.y;
        }),
        DragMode::Resize => update_placement(&mut app, &id, |p| {
            if p.bounds_mode.is_active() {
                p.bounds_w = result.rect.w;
                p.bounds_h = result.rect.h;
            } else {
                p.w = result.rect.w;
                p.h = result.rect.h;
            }
        }),
        DragMode::None => false,
    };
    if changed {
        let profile = app.profile.clone();
        app.engine.apply_profile(&profile);
    }
    drop(app);
    let mut d = drag.borrow_mut();
    d.last_canvas = (cx, cy);
    d.last_ctrl = ctrl;
    d.guides = result.guides;
    changed
}

fn rebuild_inspector(ui: &Ui, app_rc: &Rc<RefCell<App>>) {
    clear_box(&ui.inspector_box);
    *ui.inspector_status.borrow_mut() = None;
    let (source, placement, canvas_w, canvas_h, cameras, used_count) = {
        let app = app_rc.borrow();
        let scene_id = app.editor_scene_id();
        let source = app
            .selected_source_id
            .as_ref()
            .and_then(|id| app.profile.source(id))
            .cloned();
        let placement = app
            .selected_source_id
            .as_ref()
            .and_then(|id| {
                app.profile
                    .scene(&scene_id)
                    .and_then(|scene| scene.placements.iter().find(|p| &p.source_id == id))
            })
            .cloned();
        let used_count = app
            .selected_source_id
            .as_ref()
            .map(|id| app.profile.source_scene_count(id))
            .unwrap_or(0);
        let cameras = if matches!(
            source.as_ref().map(|s| &s.kind),
            Some(SourceKind::Camera { .. })
        ) {
            app.list_cameras()
        } else {
            Vec::new()
        };
        (
            source,
            placement,
            app.profile.canvas.width,
            app.profile.canvas.height,
            cameras,
            used_count,
        )
    };
    let (Some(src), Some(placement)) = (source, placement) else {
        let hint = gtk4::Label::new(Some("Select a source to edit its properties."));
        hint.set_wrap(true);
        hint.add_css_class("dim-label");
        hint.set_margin_top(12);
        ui.inspector_box.append(&hint);
        return;
    };
    let id = src.id.clone();
    let rendered_dims = if placement.bounds_mode.is_active() {
        let app = app_rc.borrow();
        let runtime = app.engine.source_dimensions(&src.id);
        bounds::rendered_size(&placement, &src.kind, runtime)
    } else {
        None
    };
    let title = gtk4::Label::new(Some(&src.name));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    ui.inspector_box.append(&title);
    if used_count > 1 {
        let shared = gtk4::Label::new(Some(&format!("Used in {used_count} scenes")));
        shared.add_css_class("dim-label");
        shared.add_css_class("caption");
        shared.set_xalign(0.0);
        ui.inspector_box.append(&shared);
    }

    let name_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name_entry = gtk4::Entry::new();
    name_entry.set_text(&src.name);
    name_entry.set_hexpand(true);
    break_coalesce_on_focus_leave(&name_entry, app_rc);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        name_entry.connect_changed(move |e| {
            let name = e.text().to_string();
            {
                let mut app = app_rc.borrow_mut();
                let is_audio = if let Some(src) = app.profile.source_mut(&id) {
                    let is_audio = src.kind.is_audio();
                    src.name = name.clone();
                    is_audio
                } else {
                    false
                };
                if is_audio {
                    if let Some(channel) = app
                        .profile
                        .audio_channels
                        .iter_mut()
                        .find(|channel| channel.source_id.as_deref() == Some(id.as_str()))
                    {
                        channel.name = name;
                    }
                }
                let key = format!("source-name:{id}");
                app.apply_live("Rename Source", Some(&key));
            }
        });
    }
    name_row.append(&name_entry);
    ui.inspector_box.append(&name_row);

    if src.kind.is_audio() {
        let (sources, sinks) = app_rc.borrow().list_audio_sources();
        let is_input = matches!(src.kind, SourceKind::AudioInput { .. });
        let current = match &src.kind {
            SourceKind::AudioInput { device } | SourceKind::AudioOutput { device } => {
                device.clone()
            }
            _ => None,
        };
        let mut options: Vec<(String, Option<String>)> = Vec::new();
        options.push((
            if is_input {
                "Default input".to_string()
            } else {
                "Default output".to_string()
            },
            None,
        ));
        if is_input {
            for device in sources.iter().filter(|source| !source.is_monitor) {
                options.push((device.description.clone(), Some(device.name.clone())));
            }
        } else {
            for sink in &sinks {
                options.push((
                    sink.description.clone(),
                    Some(format!("{}.monitor", sink.name)),
                ));
            }
        }
        if let Some(device) = &current {
            if !options
                .iter()
                .any(|(_, value)| value.as_deref() == Some(device.as_str()))
            {
                options.push((format!("Unavailable: {device}"), Some(device.clone())));
            }
        }
        let current_index = options
            .iter()
            .position(|(_, value)| value == &current)
            .unwrap_or(0);
        let labels: Vec<&str> = options.iter().map(|(label, _)| label.as_str()).collect();
        let device_dropdown = gtk4::DropDown::from_strings(&labels);
        device_dropdown.set_selected(current_index as u32);
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            let options = options.clone();
            device_dropdown.connect_selected_notify(move |dropdown| {
                let Some((_, value)) = options.get(dropdown.selected() as usize).cloned() else {
                    return;
                };
                let mut app = app_rc.borrow_mut();
                let mut changed = false;
                if let Some(src) = app.profile.source_mut(&id) {
                    match &mut src.kind {
                        SourceKind::AudioInput { device } | SourceKind::AudioOutput { device }
                            if *device != value =>
                        {
                            *device = value;
                            changed = true;
                        }
                        _ => {}
                    }
                }
                if changed {
                    app.commit_profile("Change Audio Device");
                }
            });
        }
        let device_label = gtk4::Label::new(Some("Device"));
        device_label.set_xalign(0.0);
        device_label.add_css_class("dim-label");
        ui.inspector_box.append(&device_label);
        ui.inspector_box.append(&device_dropdown);
        let status_text = app_rc
            .borrow()
            .engine
            .capture_status(&id)
            .unwrap_or_else(|| "Device unavailable".to_string());
        let status = gtk4::Label::new(Some(&status_text));
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.add_css_class("dim-label");
        *ui.inspector_status.borrow_mut() = Some((id.clone(), status.clone()));
        ui.inspector_box.append(&status);
        return;
    }

    let vis_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let vis_label = gtk4::Label::new(Some("Visible"));
    vis_label.set_xalign(0.0);
    vis_label.set_hexpand(true);
    let vis_switch = gtk4::Switch::new();
    vis_switch.set_active(placement.visible);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        vis_switch.connect_state_set(move |_, active| {
            let mut app = app_rc.borrow_mut();
            if update_placement(&mut app, &id, |p| p.visible = active) {
                app.commit_profile("Toggle Source Visibility");
            }
            glib::Propagation::Proceed
        });
    }
    vis_row.append(&vis_label);
    vis_row.append(&vis_switch);
    ui.inspector_box.append(&vis_row);

    let lock_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let lock_label = gtk4::Label::new(Some("Locked"));
    lock_label.set_xalign(0.0);
    lock_label.set_hexpand(true);
    let lock_switch = gtk4::Switch::new();
    lock_switch.set_active(placement.locked);
    lock_switch.set_tooltip_text(Some("Prevent selecting, moving or resizing on the Canvas"));
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        lock_switch.connect_state_set(move |_, active| {
            let mut app = app_rc.borrow_mut();
            if update_placement(&mut app, &id, |p| p.locked = active) {
                app.commit_profile("Toggle Source Lock");
            }
            glib::Propagation::Proceed
        });
    }
    lock_row.append(&lock_label);
    lock_row.append(&lock_switch);
    ui.inspector_box.append(&lock_row);

    // Opacity
    let op_label = gtk4::Label::new(Some("Opacity"));
    op_label.set_xalign(0.0);
    op_label.add_css_class("dim-label");
    ui.inspector_box.append(&op_label);
    let op_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 0.01);
    op_scale.set_draw_value(false);
    op_scale.set_value(placement.opacity as f64);
    break_coalesce_on_focus_leave(&op_scale, app_rc);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        op_scale.connect_value_changed(move |s| {
            let v = s.value() as f32;
            let mut app = app_rc.borrow_mut();
            update_placement(&mut app, &id, |p| p.opacity = v);
            let key = format!("opacity:{}:{id}", app.editor_scene_id());
            app.apply_live("Change Opacity", Some(&key));
        });
    }
    ui.inspector_box.append(&op_scale);

    // Geometry grid
    let geo_title = gtk4::Label::new(Some("Transform"));
    geo_title.set_xalign(0.0);
    geo_title.add_css_class("dim-label");
    ui.inspector_box.append(&geo_title);
    let bounds_active = placement.bounds_mode.is_active();
    let grid = helper_grid();
    let x_spin = spin_new(-10000.0, 20000.0, 1.0, 0);
    let y_spin = spin_new(-10000.0, 20000.0, 1.0, 0);
    let w_spin = spin_new(1.0, 20000.0, 1.0, 0);
    let h_spin = spin_new(1.0, 20000.0, 1.0, 0);
    x_spin.set_value(placement.x as f64);
    y_spin.set_value(placement.y as f64);
    if bounds_active {
        let (display_w, display_h) =
            rendered_dims.unwrap_or_else(|| bounds::effective_bounds_size(&placement));
        w_spin.set_value(display_w as f64);
        h_spin.set_value(display_h as f64);
        w_spin.set_sensitive(false);
        h_spin.set_sensitive(false);
        w_spin.set_tooltip_text(Some("Rendered size (edit Bounds width and height)"));
        h_spin.set_tooltip_text(Some("Rendered size (edit Bounds width and height)"));
    } else {
        w_spin.set_value(placement.w as f64);
        h_spin.set_value(placement.h as f64);
    }
    for (row, label, spin, field) in [(0, "X", &x_spin, 0), (1, "Y", &y_spin, 1)] {
        attach_row(&grid, row, label, spin);
        break_coalesce_on_focus_leave(spin, app_rc);
        let app_rc = app_rc.clone();
        let id = id.clone();
        spin.connect_value_changed(move |s| {
            let v = s.value() as f32;
            let mut app = app_rc.borrow_mut();
            update_placement(&mut app, &id, |p| {
                if field == 0 {
                    p.x = v;
                } else {
                    p.y = v;
                }
            });
            let key = format!("transform-{field}:{}:{id}", app.editor_scene_id());
            app.apply_live("Move Source", Some(&key));
        });
    }
    for (row, label, spin, field) in [(2, "Width", &w_spin, 2), (3, "Height", &h_spin, 3)] {
        attach_row(&grid, row, label, spin);
        if !bounds_active {
            break_coalesce_on_focus_leave(spin, app_rc);
            let app_rc = app_rc.clone();
            let id = id.clone();
            spin.connect_value_changed(move |s| {
                let v = (s.value() as f32).max(1.0);
                let mut app = app_rc.borrow_mut();
                update_placement(&mut app, &id, |p| {
                    if field == 2 {
                        p.w = v;
                    } else {
                        p.h = v;
                    }
                });
                let key = format!("transform-{field}:{}:{id}", app.editor_scene_id());
                app.apply_live("Resize Source", Some(&key));
            });
        }
    }
    ui.inspector_box.append(&grid);

    // Bounds
    let bounds_title = gtk4::Label::new(Some("Bounds"));
    bounds_title.set_xalign(0.0);
    bounds_title.add_css_class("dim-label");
    ui.inspector_box.append(&bounds_title);
    let bounds_grid = helper_grid();
    let mode_dropdown = gtk4::DropDown::from_strings(&BOUNDS_MODE_NAMES);
    let mode_idx = BOUNDS_MODES
        .iter()
        .position(|mode| *mode == placement.bounds_mode)
        .unwrap_or(0) as u32;
    mode_dropdown.set_selected(mode_idx);
    mode_dropdown.set_tooltip_text(Some("How the source is scaled relative to the bounds box"));
    attach_row(&bounds_grid, 0, "Mode", &mode_dropdown);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        mode_dropdown.connect_selected_notify(move |dropdown| {
            let Some(new_mode) = BOUNDS_MODES.get(dropdown.selected() as usize).copied() else {
                return;
            };
            let mut app = app_rc.borrow_mut();
            let scene_id = app.editor_scene_id();
            let runtime = app.engine.source_dimensions(&id);
            let kind = app.profile.source(&id).map(|source| source.kind.clone());
            let mut changed = false;
            if let Some(kind) = kind.as_ref() {
                if let Some(scene) = app.profile.scene_mut(&scene_id) {
                    if let Some(placement) = scene
                        .placements
                        .iter_mut()
                        .find(|placement| placement.source_id == id)
                    {
                        changed = bounds::set_bounds_mode(placement, new_mode, kind, runtime);
                    }
                }
            }
            if changed {
                app.apply_live("Change Bounds Mode", None);
                app.profile_rev = app.profile_rev.wrapping_add(1);
            }
        });
    }

    let align_label = gtk4::Label::new(Some("Alignment"));
    align_label.set_xalign(0.0);
    align_label.set_valign(gtk4::Align::Start);
    align_label.add_css_class("dim-label");
    let align_grid = gtk4::Grid::new();
    align_grid.set_row_spacing(4);
    align_grid.set_column_spacing(4);
    align_grid.set_halign(gtk4::Align::Start);
    align_grid.set_sensitive(bounds_active);
    let (active_row, active_col) =
        bounds_align_indices(placement.bounds_align_x, placement.bounds_align_y);
    let mut align_buttons: Vec<gtk4::ToggleButton> = Vec::with_capacity(9);
    let mut group_leader: Option<gtk4::ToggleButton> = None;
    for row in 0..3 {
        for col in 0..3 {
            let button = gtk4::ToggleButton::with_label(BOUNDS_ALIGN_GLYPHS[row][col]);
            button.set_tooltip_text(Some(BOUNDS_ALIGN_TIPS[row][col]));
            button.set_size_request(34, -1);
            if let Some(leader) = group_leader.as_ref() {
                button.set_group(Some(leader));
            } else {
                group_leader = Some(button.clone());
            }
            if row == active_row && col == active_col {
                button.set_active(true);
            }
            align_grid.attach(&button, col as i32, row as i32, 1, 1);
            align_buttons.push(button);
        }
    }
    for (index, button) in align_buttons.iter().enumerate() {
        let row = index / 3;
        let col = index % 3;
        let (align_x, align_y) = bounds_align_from_indices(row, col);
        let app_rc = app_rc.clone();
        let id = id.clone();
        button.connect_toggled(move |button| {
            if !button.is_active() {
                return;
            }
            let mut app = app_rc.borrow_mut();
            let changed = update_placement(&mut app, &id, |placement| {
                placement.bounds_align_x = align_x;
                placement.bounds_align_y = align_y;
            });
            if changed {
                app.apply_live("Change Bounds Alignment", None);
            }
        });
    }
    bounds_grid.attach(&align_label, 0, 1, 1, 1);
    bounds_grid.attach(&align_grid, 1, 1, 1, 1);

    let (seed_bw, seed_bh) = if bounds_active {
        bounds::effective_bounds_size(&placement)
    } else {
        (placement.w, placement.h)
    };
    let bw_spin = spin_new(1.0, 20000.0, 1.0, 0);
    let bh_spin = spin_new(1.0, 20000.0, 1.0, 0);
    bw_spin.set_value(seed_bw as f64);
    bh_spin.set_value(seed_bh as f64);
    bw_spin.set_sensitive(bounds_active);
    bh_spin.set_sensitive(bounds_active);
    attach_row(&bounds_grid, 2, "Width", &bw_spin);
    attach_row(&bounds_grid, 3, "Height", &bh_spin);
    for (spin, is_width) in [(&bw_spin, true), (&bh_spin, false)] {
        break_coalesce_on_focus_leave(spin, app_rc);
        let app_rc = app_rc.clone();
        let id = id.clone();
        let kind = src.kind.clone();
        let w_spin_ref = w_spin.clone();
        let h_spin_ref = h_spin.clone();
        spin.connect_value_changed(move |spin| {
            let v = (spin.value() as f32).max(1.0);
            let mut app = app_rc.borrow_mut();
            let changed = update_placement(&mut app, &id, |placement| {
                if is_width {
                    placement.bounds_w = v;
                } else {
                    placement.bounds_h = v;
                }
            });
            if changed {
                let key = format!(
                    "bounds-{}:{}:{id}",
                    if is_width { "w" } else { "h" },
                    app.editor_scene_id()
                );
                app.apply_live("Resize Bounds", Some(&key));
                drop(app);
                refresh_rendered_size_spins(&app_rc, &id, &kind, &w_spin_ref, &h_spin_ref);
            }
        });
    }
    let crop_bounds_check = gtk4::CheckButton::with_label("Crop to bounds");
    crop_bounds_check.set_active(placement.crop_to_bounds);
    crop_bounds_check.set_sensitive(placement.bounds_mode.can_crop_to_bounds());
    crop_bounds_check.set_tooltip_text(Some(
        "Clip overflow to the bounds box in Cover, Fill Width and Fill Height",
    ));
    bounds_grid.attach(&crop_bounds_check, 1, 4, 1, 1);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        let kind = src.kind.clone();
        let w_spin_ref = w_spin.clone();
        let h_spin_ref = h_spin.clone();
        crop_bounds_check.connect_toggled(move |check| {
            let active = check.is_active();
            let mut app = app_rc.borrow_mut();
            let changed = update_placement(&mut app, &id, |placement| {
                placement.crop_to_bounds = active;
            });
            if changed {
                app.apply_live("Toggle Crop to Bounds", None);
                drop(app);
                refresh_rendered_size_spins(&app_rc, &id, &kind, &w_spin_ref, &h_spin_ref);
            }
        });
    }
    ui.inspector_box.append(&bounds_grid);

    // Crop grid
    let crop_title = gtk4::Label::new(Some("Crop (px)"));
    crop_title.set_xalign(0.0);
    crop_title.add_css_class("dim-label");
    ui.inspector_box.append(&crop_title);
    let crop_grid = helper_grid();
    let cl = spin_new(0.0, 10000.0, 1.0, 0);
    let ct = spin_new(0.0, 10000.0, 1.0, 0);
    let cr = spin_new(0.0, 10000.0, 1.0, 0);
    let cb = spin_new(0.0, 10000.0, 1.0, 0);
    cl.set_value(placement.crop_left as f64);
    ct.set_value(placement.crop_top as f64);
    cr.set_value(placement.crop_right as f64);
    cb.set_value(placement.crop_bottom as f64);
    for (row, label, spin, field) in [
        (0, "Left", &cl, 0),
        (1, "Top", &ct, 1),
        (2, "Right", &cr, 2),
        (3, "Bottom", &cb, 3),
    ] {
        attach_row(&crop_grid, row, label, spin);
        break_coalesce_on_focus_leave(spin, app_rc);
        let app_rc = app_rc.clone();
        let id = id.clone();
        let kind = src.kind.clone();
        let w_spin_ref = w_spin.clone();
        let h_spin_ref = h_spin.clone();
        spin.connect_value_changed(move |s| {
            let v = s.value() as f32;
            let mut app = app_rc.borrow_mut();
            let changed = update_placement(&mut app, &id, |p| match field {
                0 => p.crop_left = v,
                1 => p.crop_top = v,
                2 => p.crop_right = v,
                _ => p.crop_bottom = v,
            });
            if changed {
                let key = format!("crop-{field}:{}:{id}", app.editor_scene_id());
                app.apply_live("Edit Crop", Some(&key));
                drop(app);
                refresh_rendered_size_spins(&app_rc, &id, &kind, &w_spin_ref, &h_spin_ref);
            }
        });
    }
    ui.inspector_box.append(&crop_grid);

    // Scaling filter
    let filter_grid = helper_grid();
    let filter_dropdown = dropdown_from_options(ScaleFilter::options(), |v| v.label());
    let filter_idx = ScaleFilter::options()
        .iter()
        .position(|f| *f == placement.scale_filter)
        .unwrap_or_else(|| {
            ScaleFilter::options()
                .iter()
                .position(|f| *f == ScaleFilter::default())
                .unwrap_or(0)
        }) as u32;
    filter_dropdown.set_selected(filter_idx);
    if matches!(&src.kind, SourceKind::SolidColor { .. }) {
        filter_dropdown.set_sensitive(false);
        filter_dropdown.set_tooltip_text(Some(
            "Solid Color is uniform; the scaling filter has no effect",
        ));
    }
    attach_row(&filter_grid, 0, "Scaling filter", &filter_dropdown);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        filter_dropdown.connect_selected_notify(move |dropdown| {
            let Some(new_filter) = ScaleFilter::options()
                .get(dropdown.selected() as usize)
                .copied()
            else {
                return;
            };
            let mut app = app_rc.borrow_mut();
            if update_placement(&mut app, &id, |p| p.scale_filter = new_filter) {
                app.apply_live("Change Scaling Filter", None);
            }
        });
    }
    ui.inspector_box.append(&filter_grid);

    // Fill (Solid Color content is its own uniform color, so Fill does not apply)
    if !matches!(&src.kind, SourceKind::SolidColor { .. }) {
        let fill_title = gtk4::Label::new(Some("Fill"));
        fill_title.set_xalign(0.0);
        fill_title.add_css_class("dim-label");
        ui.inspector_box.append(&fill_title);
        let fill_grid = helper_grid();
        let fill_switch = gtk4::Switch::new();
        fill_switch.set_active(placement.fill_enabled);
        fill_switch.set_halign(gtk4::Align::Start);
        fill_switch.set_tooltip_text(Some("Paint a solid color behind the source content"));
        attach_row(&fill_grid, 0, "Enabled", &fill_switch);
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            fill_switch.connect_state_set(move |_, active| {
                let mut app = app_rc.borrow_mut();
                if update_placement(&mut app, &id, |p| p.fill_enabled = active) {
                    app.commit_profile("Toggle Fill");
                }
                glib::Propagation::Proceed
            });
        }
        let fill_color_field = color_picker_field(
            &placement.fill_color,
            "Fill color",
            placement.fill_enabled,
            app_rc,
            {
                let id = id.clone();
                move |app, color, discrete| {
                    if update_placement(app, &id, |p| p.fill_color = color.to_string()) {
                        let label = "Change Fill Color";
                        if discrete {
                            app.apply_live(label, None);
                        } else {
                            let key = format!("fill-color:{}:{id}", app.editor_scene_id());
                            app.apply_live(label, Some(&key));
                        }
                    }
                }
            },
        );
        attach_row(&fill_grid, 1, "Color", &fill_color_field);
        ui.inspector_box.append(&fill_grid);
    }

    // Stroke
    let stroke_title = gtk4::Label::new(Some("Stroke"));
    stroke_title.set_xalign(0.0);
    stroke_title.add_css_class("dim-label");
    ui.inspector_box.append(&stroke_title);
    let stroke_grid = helper_grid();
    let stroke_switch = gtk4::Switch::new();
    stroke_switch.set_active(placement.stroke_enabled);
    stroke_switch.set_halign(gtk4::Align::Start);
    stroke_switch.set_tooltip_text(Some("Draw a solid border around the placement frame"));
    attach_row(&stroke_grid, 0, "Enabled", &stroke_switch);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        stroke_switch.connect_state_set(move |_, active| {
            let mut app = app_rc.borrow_mut();
            if update_placement(&mut app, &id, |p| p.stroke_enabled = active) {
                app.commit_profile("Toggle Stroke");
            }
            glib::Propagation::Proceed
        });
    }
    let stroke_color_field = color_picker_field(
        &placement.stroke_color,
        "Stroke color",
        placement.stroke_enabled,
        app_rc,
        {
            let id = id.clone();
            move |app, color, discrete| {
                if update_placement(app, &id, |p| p.stroke_color = color.to_string()) {
                    let label = "Change Stroke Color";
                    if discrete {
                        app.apply_live(label, None);
                    } else {
                        let key = format!("stroke-color:{}:{id}", app.editor_scene_id());
                        app.apply_live(label, Some(&key));
                    }
                }
            }
        },
    );
    attach_row(&stroke_grid, 1, "Color", &stroke_color_field);
    let stroke_width_spin = spin_new(0.1, 500.0, 0.1, 1);
    let stroke_width_display = if placement.stroke_width.is_finite() {
        placement.stroke_width.clamp(0.1, 500.0)
    } else {
        4.0
    };
    stroke_width_spin.set_value(stroke_width_display as f64);
    stroke_width_spin.set_sensitive(placement.stroke_enabled);
    stroke_width_spin.set_tooltip_text(Some("Stroke thickness in canvas pixels"));
    attach_row(&stroke_grid, 2, "Width", &stroke_width_spin);
    break_coalesce_on_focus_leave(&stroke_width_spin, app_rc);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        stroke_width_spin.connect_value_changed(move |spin| {
            let width = spin.value() as f32;
            let mut app = app_rc.borrow_mut();
            update_placement(&mut app, &id, |p| p.stroke_width = width);
            let key = format!("stroke-width:{}:{id}", app.editor_scene_id());
            app.apply_live("Change Stroke Width", Some(&key));
        });
    }
    let stroke_align_dropdown = dropdown_from_options(StrokeAlign::options(), |v| v.label());
    let stroke_align_index = StrokeAlign::options()
        .iter()
        .position(|align| *align == placement.stroke_align)
        .unwrap_or(0) as u32;
    stroke_align_dropdown.set_selected(stroke_align_index);
    stroke_align_dropdown.set_sensitive(placement.stroke_enabled);
    stroke_align_dropdown.set_tooltip_text(Some(
        "Where the stroke thickness grows relative to the placement frame",
    ));
    attach_row(&stroke_grid, 3, "Alignment", &stroke_align_dropdown);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        stroke_align_dropdown.connect_selected_notify(move |dropdown| {
            let Some(align) = StrokeAlign::options()
                .get(dropdown.selected() as usize)
                .copied()
            else {
                return;
            };
            let mut app = app_rc.borrow_mut();
            if update_placement(&mut app, &id, |p| p.stroke_align = align) {
                app.apply_live("Change Stroke Alignment", None);
            }
        });
    }
    ui.inspector_box.append(&stroke_grid);

    // Corners
    let corners_title = gtk4::Label::new(Some("Corners"));
    corners_title.set_xalign(0.0);
    corners_title.add_css_class("dim-label");
    ui.inspector_box.append(&corners_title);
    let corners_grid = helper_grid();
    let corner_radius_spin = spin_new(0.0, 1000.0, 0.1, 1);
    let corner_radius_display = if placement.corner_radius.is_finite() {
        placement.corner_radius.clamp(0.0, 1000.0)
    } else {
        0.0
    };
    corner_radius_spin.set_value(corner_radius_display as f64);
    corner_radius_spin
        .set_tooltip_text(Some("Corner radius in canvas pixels (0 disables rounding)"));
    attach_row(&corners_grid, 0, "Radius", &corner_radius_spin);
    break_coalesce_on_focus_leave(&corner_radius_spin, app_rc);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        corner_radius_spin.connect_value_changed(move |spin| {
            let radius = spin.value() as f32;
            let mut app = app_rc.borrow_mut();
            update_placement(&mut app, &id, |p| p.corner_radius = radius);
            let key = format!("corner-radius:{}:{id}", app.editor_scene_id());
            app.apply_live("Change Corner Radius", Some(&key));
        });
    }
    ui.inspector_box.append(&corners_grid);

    // Shadows
    let shadows_title = gtk4::Label::new(Some("Shadows"));
    shadows_title.set_xalign(0.0);
    shadows_title.add_css_class("dim-label");
    ui.inspector_box.append(&shadows_title);
    if placement.shadows.is_empty() {
        let hint = gtk4::Label::new(Some("No shadows yet. Add one below."));
        hint.set_xalign(0.0);
        hint.add_css_class("dim-label");
        ui.inspector_box.append(&hint);
    }
    for (idx, shadow) in placement.shadows.iter().enumerate() {
        let frame = gtk4::Frame::new(None);
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.set_margin_top(8);
        card.set_margin_bottom(8);
        card.set_margin_start(8);
        card.set_margin_end(8);
        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let kind_dropdown = dropdown_from_options(ShadowKind::options(), |k| k.label());
        let kind_index = ShadowKind::options()
            .iter()
            .position(|kind| *kind == shadow.kind)
            .unwrap_or(0) as u32;
        kind_dropdown.set_selected(kind_index);
        kind_dropdown.set_hexpand(true);
        kind_dropdown.set_tooltip_text(Some(
            "Outer casts a shadow behind the placement; Inner casts one inside its silhouette",
        ));
        let enabled_switch = gtk4::Switch::new();
        enabled_switch.set_active(shadow.enabled);
        enabled_switch.set_valign(gtk4::Align::Center);
        enabled_switch.set_tooltip_text(Some("Enable this shadow"));
        let up = gtk4::Button::from_icon_name("go-up-symbolic");
        let down = gtk4::Button::from_icon_name("go-down-symbolic");
        let remove = gtk4::Button::from_icon_name("user-trash-symbolic");
        up.set_tooltip_text(Some("Move shadow earlier (painted below)"));
        down.set_tooltip_text(Some("Move shadow later (painted above)"));
        remove.set_tooltip_text(Some("Remove shadow"));
        up.set_sensitive(idx > 0);
        down.set_sensitive(idx + 1 < placement.shadows.len());
        header.append(&kind_dropdown);
        header.append(&enabled_switch);
        header.append(&up);
        header.append(&down);
        header.append(&remove);
        card.append(&header);

        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            kind_dropdown.connect_selected_notify(move |dropdown| {
                let Some(kind) = ShadowKind::options()
                    .get(dropdown.selected() as usize)
                    .copied()
                else {
                    return;
                };
                let mut app = app_rc.borrow_mut();
                if update_placement(&mut app, &id, |p| {
                    if let Some(shadow) = p.shadows.get_mut(idx) {
                        shadow.kind = kind;
                    }
                }) {
                    app.apply_live("Change Shadow Type", None);
                }
            });
        }
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            enabled_switch.connect_state_set(move |_, active| {
                let mut app = app_rc.borrow_mut();
                if update_placement(&mut app, &id, |p| {
                    if let Some(shadow) = p.shadows.get_mut(idx) {
                        shadow.enabled = active;
                    }
                }) {
                    app.commit_profile("Toggle Shadow");
                }
                glib::Propagation::Proceed
            });
        }
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            up.connect_clicked(move |_| {
                let mut app = app_rc.borrow_mut();
                let changed = update_placement(&mut app, &id, |p| {
                    if idx > 0 && idx < p.shadows.len() {
                        p.shadows.swap(idx, idx - 1);
                    }
                });
                if changed {
                    app.commit_profile("Reorder Shadow");
                }
            });
        }
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            down.connect_clicked(move |_| {
                let mut app = app_rc.borrow_mut();
                let changed = update_placement(&mut app, &id, |p| {
                    if idx + 1 < p.shadows.len() {
                        p.shadows.swap(idx, idx + 1);
                    }
                });
                if changed {
                    app.commit_profile("Reorder Shadow");
                }
            });
        }
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            remove.connect_clicked(move |_| {
                let mut app = app_rc.borrow_mut();
                let changed = update_placement(&mut app, &id, |p| {
                    if idx < p.shadows.len() {
                        p.shadows.remove(idx);
                    }
                });
                if changed {
                    app.commit_profile("Remove Shadow");
                }
            });
        }

        let grid = helper_grid();
        let shadow_color_field =
            color_picker_field(&shadow.color, "Shadow color", shadow.enabled, app_rc, {
                let id = id.clone();
                move |app, color, discrete| {
                    if update_placement(app, &id, |p| {
                        if let Some(shadow) = p.shadows.get_mut(idx) {
                            shadow.color = color.to_string();
                        }
                    }) {
                        let label = "Change Shadow Color";
                        if discrete {
                            app.apply_live(label, None);
                        } else {
                            let key = format!("shadow-color:{}:{id}:{idx}", app.editor_scene_id());
                            app.apply_live(label, Some(&key));
                        }
                    }
                }
            });
        attach_row(&grid, 0, "Color", &shadow_color_field);

        let offset_x_spin = spin_new(-2000.0, 2000.0, 1.0, 1);
        offset_x_spin.set_value(clamped_spin_value(shadow.offset_x, -2000.0, 2000.0, 0.0));
        offset_x_spin.set_tooltip_text(Some("Horizontal offset in canvas pixels"));
        let offset_y_spin = spin_new(-2000.0, 2000.0, 1.0, 1);
        offset_y_spin.set_value(clamped_spin_value(shadow.offset_y, -2000.0, 2000.0, 4.0));
        offset_y_spin.set_tooltip_text(Some("Vertical offset in canvas pixels"));
        let blur_spin = spin_new(0.0, 1000.0, 0.1, 1);
        blur_spin.set_value(clamped_spin_value(shadow.blur, 0.0, 1000.0, 12.0));
        blur_spin.set_tooltip_text(Some(
            "Shadow blur radius in canvas pixels (0 is a hard edge)",
        ));
        let spread_spin = spin_new(-1000.0, 1000.0, 0.1, 1);
        spread_spin.set_value(clamped_spin_value(shadow.spread, -1000.0, 1000.0, 0.0));
        spread_spin.set_tooltip_text(Some(
            "Positive expands the shadow silhouette; negative shrinks it (Inner reaches further inward)",
        ));
        for (spin, sensitive) in [
            (&offset_x_spin, shadow.enabled),
            (&offset_y_spin, shadow.enabled),
            (&blur_spin, shadow.enabled),
            (&spread_spin, shadow.enabled),
        ] {
            spin.set_sensitive(sensitive);
        }
        attach_row(&grid, 1, "Offset X", &offset_x_spin);
        attach_row(&grid, 2, "Offset Y", &offset_y_spin);
        attach_row(&grid, 3, "Blur", &blur_spin);
        attach_row(&grid, 4, "Spread", &spread_spin);
        for (field, spin) in [
            (0, offset_x_spin),
            (1, offset_y_spin),
            (2, blur_spin),
            (3, spread_spin),
        ] {
            break_coalesce_on_focus_leave(&spin, app_rc);
            let app_rc = app_rc.clone();
            let id = id.clone();
            spin.connect_value_changed(move |s| {
                let value = s.value() as f32;
                let mut app = app_rc.borrow_mut();
                update_placement(&mut app, &id, |p| {
                    if let Some(shadow) = p.shadows.get_mut(idx) {
                        match field {
                            0 => shadow.offset_x = value,
                            1 => shadow.offset_y = value,
                            2 => shadow.blur = value,
                            _ => shadow.spread = value,
                        }
                    }
                });
                let key = format!("shadow-field:{field}:{}:{id}:{idx}", app.editor_scene_id());
                app.apply_live("Change Shadow", Some(&key));
            });
        }
        card.append(&grid);
        frame.set_child(Some(&card));
        ui.inspector_box.append(&frame);
    }
    let add_shadow = gtk4::Button::with_label("Add shadow");
    add_shadow.set_halign(gtk4::Align::Start);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        add_shadow.connect_clicked(move |_| {
            let mut app = app_rc.borrow_mut();
            if update_placement(&mut app, &id, |p| {
                p.shadows.push(ShadowConfig::default());
            }) {
                app.commit_profile("Add Shadow");
            }
        });
    }
    ui.inspector_box.append(&add_shadow);

    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    ui.inspector_box.append(&sep);

    // Kind-specific properties
    match &src.kind {
        SourceKind::SolidColor { color } => {
            let grid = helper_grid();
            let color_field = color_picker_field(color, "Solid Color", true, app_rc, {
                let id = id.clone();
                move |app, value, discrete| {
                    if let Some(src) = app.profile.source_mut(&id) {
                        if let SourceKind::SolidColor { color } = &mut src.kind {
                            *color = value.to_string();
                        }
                    }
                    let label = "Change Source Color";
                    if discrete {
                        app.apply_live(label, None);
                    } else {
                        let key = format!("solid-color:{id}");
                        app.apply_live(label, Some(&key));
                    }
                }
            });
            attach_row(&grid, 0, "Color", &color_field);
            ui.inspector_box.append(&grid);
        }
        SourceKind::Text {
            text,
            font_family,
            font_size,
            color,
            max_width,
        } => {
            let grid = helper_grid();
            let text_entry = gtk4::Entry::new();
            text_entry.set_text(text);
            attach_row(&grid, 0, "Text", &text_entry);
            let fam_entry = gtk4::Entry::new();
            fam_entry.set_text(font_family);
            attach_row(&grid, 1, "Font", &fam_entry);
            let size_spin = spin_new(4.0, 400.0, 1.0, 0);
            size_spin.set_value(*font_size as f64);
            attach_row(&grid, 2, "Size", &size_spin);
            let color_field = color_picker_field(color, "Text color", true, app_rc, {
                let id = id.clone();
                move |app, value, discrete| {
                    if let Some(src) = app.profile.source_mut(&id) {
                        if let SourceKind::Text { color, .. } = &mut src.kind {
                            *color = value.to_string();
                        }
                    }
                    let label = "Change Text Color";
                    if discrete {
                        app.apply_live(label, None);
                    } else {
                        let key = format!("text-color:{id}");
                        app.apply_live(label, Some(&key));
                    }
                }
            });
            attach_row(&grid, 3, "Color", &color_field);
            let wrap_spin = spin_new(0.0, 8000.0, 10.0, 0);
            wrap_spin.set_value(*max_width as f64);
            attach_row(&grid, 4, "Wrap width", &wrap_spin);
            for (kind_field, widget) in [
                (0, text_entry.clone().upcast::<gtk4::Widget>()),
                (1, fam_entry.clone().upcast::<gtk4::Widget>()),
            ] {
                break_coalesce_on_focus_leave(&widget, app_rc);
                let _ = widget;
                let app_rc = app_rc.clone();
                let id = id.clone();
                match kind_field {
                    0 => {
                        text_entry.connect_changed(move |e| {
                            let v = e.text().to_string();
                            let mut app = app_rc.borrow_mut();
                            if let Some(src) = app.profile.source_mut(&id) {
                                if let SourceKind::Text { text, .. } = &mut src.kind {
                                    *text = v.clone();
                                }
                            }
                            let key = format!("text-content:{id}");
                            app.apply_live("Edit Text", Some(&key));
                        });
                    }
                    _ => {
                        fam_entry.connect_changed(move |e| {
                            let v = e.text().to_string();
                            let mut app = app_rc.borrow_mut();
                            if let Some(src) = app.profile.source_mut(&id) {
                                if let SourceKind::Text { font_family, .. } = &mut src.kind {
                                    *font_family = v.clone();
                                }
                            }
                            let key = format!("text-font:{id}");
                            app.apply_live("Edit Text Font", Some(&key));
                        });
                    }
                }
            }
            break_coalesce_on_focus_leave(&size_spin, app_rc);
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                size_spin.connect_value_changed(move |s| {
                    let v = s.value() as f32;
                    let mut app = app_rc.borrow_mut();
                    if let Some(src) = app.profile.source_mut(&id) {
                        if let SourceKind::Text { font_size, .. } = &mut src.kind {
                            *font_size = v;
                        }
                    }
                    let key = format!("text-size:{id}");
                    app.apply_live("Change Text Size", Some(&key));
                });
            }
            break_coalesce_on_focus_leave(&wrap_spin, app_rc);
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                wrap_spin.connect_value_changed(move |s| {
                    let v = s.value() as f32;
                    let mut app = app_rc.borrow_mut();
                    if let Some(src) = app.profile.source_mut(&id) {
                        if let SourceKind::Text { max_width, .. } = &mut src.kind {
                            *max_width = v;
                        }
                    }
                    let key = format!("text-wrap:{id}");
                    app.apply_live("Change Text Wrap", Some(&key));
                });
            }
            ui.inspector_box.append(&grid);
        }
        SourceKind::Image { path } => {
            let path_label = gtk4::Label::new(Some(if path.is_empty() {
                "No image selected"
            } else {
                path
            }));
            path_label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
            path_label.set_xalign(0.0);
            ui.inspector_box.append(&path_label);
            let btn = gtk4::Button::with_label("Choose image…");
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                btn.connect_clicked(move |_| {
                    let app_rc2 = app_rc.clone();
                    let id2 = id.clone();
                    choose_file(&app_rc, "Choose image", move |path| {
                        let path_str = path.to_string_lossy().to_string();
                        let dims = camerino_render::render_util::load_image(&path_str)
                            .map(|i| (i.width, i.height));
                        let mut app = app_rc2.borrow_mut();
                        let cw = app.profile.canvas.width as f32;
                        let ch = app.profile.canvas.height as f32;
                        if let Some(src) = app.profile.source_mut(&id2) {
                            if let SourceKind::Image { path } = &mut src.kind {
                                *path = path_str.clone();
                            }
                        }
                        if let Some((iw, ih)) = dims {
                            update_placement(&mut app, &id2, |p| {
                                let scale =
                                    (cw * 0.8 / iw as f32).min(ch * 0.8 / ih as f32).min(1.0);
                                p.w = (iw as f32 * scale).max(16.0);
                                p.h = (ih as f32 * scale).max(16.0);
                                p.x = ((cw - p.w) / 2.0).max(0.0);
                                p.y = ((ch - p.h) / 2.0).max(0.0);
                            });
                        }
                        app.commit_profile("Choose Image");
                    });
                });
            }
            ui.inspector_box.append(&btn);
        }
        SourceKind::Media {
            path,
            loop_playback,
        } => {
            let path_label = gtk4::Label::new(Some(if path.is_empty() {
                "No video selected"
            } else {
                path
            }));
            path_label.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
            path_label.set_xalign(0.0);
            ui.inspector_box.append(&path_label);
            let choose_btn = gtk4::Button::with_label("Choose video…");
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                choose_btn.connect_clicked(move |_| {
                    let app_rc2 = app_rc.clone();
                    let id2 = id.clone();
                    choose_file(&app_rc, "Choose video", move |path| {
                        let path_str = path.to_string_lossy().to_string();
                        let dims = App::probe_media(&path_str);
                        let mut app = app_rc2.borrow_mut();
                        let cw = app.profile.canvas.width as f32;
                        let ch = app.profile.canvas.height as f32;
                        if let Some(src) = app.profile.source_mut(&id2) {
                            if let SourceKind::Media { path, .. } = &mut src.kind {
                                *path = path_str.clone();
                            }
                        }
                        if let Some((iw, ih)) = dims {
                            update_placement(&mut app, &id2, |p| {
                                let scale =
                                    (cw * 0.8 / iw as f32).min(ch * 0.8 / ih as f32).min(1.0);
                                p.w = (iw as f32 * scale).max(16.0);
                                p.h = (ih as f32 * scale).max(16.0);
                                p.x = ((cw - p.w) / 2.0).max(0.0);
                                p.y = ((ch - p.h) / 2.0).max(0.0);
                            });
                        }
                        app.commit_profile("Choose Video");
                    });
                });
            }
            ui.inspector_box.append(&choose_btn);
            let loop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let loop_lbl = gtk4::Label::new(Some("Loop"));
            loop_lbl.set_xalign(0.0);
            loop_lbl.set_hexpand(true);
            let loop_switch = gtk4::Switch::new();
            loop_switch.set_active(*loop_playback);
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                loop_switch.connect_state_set(move |_, active| {
                    let mut app = app_rc.borrow_mut();
                    if let Some(src) = app.profile.source_mut(&id) {
                        if let SourceKind::Media { loop_playback, .. } = &mut src.kind {
                            *loop_playback = active;
                        }
                    }
                    app.commit_profile("Toggle Loop");
                    glib::Propagation::Proceed
                });
            }
            loop_row.append(&loop_lbl);
            loop_row.append(&loop_switch);
            ui.inspector_box.append(&loop_row);
            let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let pause_btn = gtk4::Button::with_label("Pause / Play");
            let restart_btn = gtk4::Button::with_label("Restart");
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                pause_btn.connect_clicked(move |_| {
                    let playing = app_rc
                        .borrow()
                        .engine
                        .media_is_playing(&id)
                        .unwrap_or(false);
                    let mut app = app_rc.borrow_mut();
                    if playing {
                        app.engine.media_pause(&id);
                    } else {
                        app.engine.media_resume(&id);
                    }
                });
            }
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                restart_btn.connect_clicked(move |_| {
                    app_rc.borrow_mut().engine.media_restart(&id);
                });
            }
            ctrl_row.append(&pause_btn);
            ctrl_row.append(&restart_btn);
            ui.inspector_box.append(&ctrl_row);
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
            let grid = helper_grid();
            let url_entry = gtk4::Entry::new();
            url_entry.set_text(url);
            url_entry.set_placeholder_text(Some("https://example.com"));
            attach_row(&grid, 0, "URL", &url_entry);
            let bw = spin_new(16.0, 7680.0, 16.0, 0);
            bw.set_value(*base_width as f64);
            attach_row(&grid, 1, "Page width", &bw);
            let bh = spin_new(16.0, 4320.0, 16.0, 0);
            bh.set_value(*base_height as f64);
            attach_row(&grid, 2, "Page height", &bh);
            let css_label = gtk4::Label::new(Some("Custom CSS"));
            css_label.set_xalign(0.0);
            css_label.add_css_class("dim-label");
            let css_view = gtk4::TextView::new();
            css_view.buffer().set_text(css);
            let css_scroll = gtk4::ScrolledWindow::new();
            css_scroll.set_min_content_height(64);
            css_scroll.set_child(Some(&css_view));
            let js_label = gtk4::Label::new(Some("Custom JavaScript"));
            js_label.set_xalign(0.0);
            js_label.add_css_class("dim-label");
            let js_view = gtk4::TextView::new();
            js_view.buffer().set_text(js);
            let js_scroll = gtk4::ScrolledWindow::new();
            js_scroll.set_min_content_height(64);
            js_scroll.set_child(Some(&js_view));
            let trans_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let trans_lbl = gtk4::Label::new(Some("Transparent background"));
            trans_lbl.set_xalign(0.0);
            trans_lbl.set_hexpand(true);
            let trans_switch = gtk4::Switch::new();
            trans_switch.set_active(*transparent);
            trans_row.append(&trans_lbl);
            trans_row.append(&trans_switch);
            let mute_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let mute_lbl = gtk4::Label::new(Some("Mute audio"));
            mute_lbl.set_xalign(0.0);
            mute_lbl.set_hexpand(true);
            let mute_switch = gtk4::Switch::new();
            mute_switch.set_active(*muted);
            mute_row.append(&mute_lbl);
            mute_row.append(&mute_switch);
            let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let apply_btn = gtk4::Button::with_label("Apply");
            apply_btn.add_css_class("suggested-action");
            let reload_btn = gtk4::Button::with_label("Reload");
            btn_row.append(&apply_btn);
            btn_row.append(&reload_btn);

            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                apply_btn.connect_clicked(move |_| {
                    let url = url_entry.text().to_string();
                    let css = css_view
                        .buffer()
                        .text(
                            &css_view.buffer().start_iter(),
                            &css_view.buffer().end_iter(),
                            false,
                        )
                        .to_string();
                    let js = js_view
                        .buffer()
                        .text(
                            &js_view.buffer().start_iter(),
                            &js_view.buffer().end_iter(),
                            false,
                        )
                        .to_string();
                    let bw = bw.value() as u32;
                    let bh = bh.value() as u32;
                    let transparent = trans_switch.is_active();
                    let muted = mute_switch.is_active();
                    let mut app = app_rc.borrow_mut();
                    if let Some(src) = app.profile.source_mut(&id) {
                        src.kind = SourceKind::Browser {
                            url: url.clone(),
                            css: css.clone(),
                            js: js.clone(),
                            transparent,
                            muted,
                            base_width: bw.max(16),
                            base_height: bh.max(16),
                        };
                    }
                    app.profile.ensure_browser_channel();
                    app.commit_profile("Apply Browser Settings");
                });
            }
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                reload_btn.connect_clicked(move |_| {
                    app_rc.borrow_mut().engine.browser_reload(&id);
                });
            }
            ui.inspector_box.append(&grid);
            ui.inspector_box.append(&css_label);
            ui.inspector_box.append(&css_scroll);
            ui.inspector_box.append(&js_label);
            ui.inspector_box.append(&js_scroll);
            ui.inspector_box.append(&trans_row);
            ui.inspector_box.append(&mute_row);
            ui.inspector_box.append(&btn_row);
        }
        SourceKind::Monitor { .. } => {
            let status = gtk4::Label::new(Some("No monitor selected"));
            status.set_xalign(0.0);
            status.set_wrap(true);
            status.add_css_class("dim-label");
            *ui.inspector_status.borrow_mut() = Some((id.clone(), status.clone()));
            let btn = gtk4::Button::with_label("Select monitor…");
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                btn.connect_clicked(move |_| {
                    let res = {
                        let mut app = app_rc.borrow_mut();
                        app.engine.select_portal_source(&id)
                    };
                    if let Err(e) = res {
                        notify_error(&app_rc, &e);
                    }
                });
            }
            ui.inspector_box.append(&status);
            ui.inspector_box.append(&btn);
        }
        SourceKind::Window { .. } => {
            let status = gtk4::Label::new(Some("No window selected"));
            status.set_xalign(0.0);
            status.set_wrap(true);
            status.add_css_class("dim-label");
            *ui.inspector_status.borrow_mut() = Some((id.clone(), status.clone()));
            let btn = gtk4::Button::with_label("Select window…");
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                btn.connect_clicked(move |_| {
                    let res = {
                        let mut app = app_rc.borrow_mut();
                        app.engine.select_portal_source(&id)
                    };
                    if let Err(e) = res {
                        notify_error(&app_rc, &e);
                    }
                });
            }
            ui.inspector_box.append(&status);
            ui.inspector_box.append(&btn);
        }
        SourceKind::Camera {
            node_id,
            node_name,
            format,
            controls,
        } => {
            let status = gtk4::Label::new(Some("No camera selected"));
            status.set_xalign(0.0);
            status.set_wrap(true);
            status.add_css_class("dim-label");
            *ui.inspector_status.borrow_mut() = Some((id.clone(), status.clone()));
            ui.inspector_box.append(&status);
            if cameras.is_empty() {
                let lbl = gtk4::Label::new(Some("No cameras found in PipeWire"));
                lbl.add_css_class("dim-label");
                lbl.set_xalign(0.0);
                ui.inspector_box.append(&lbl);
            } else {
                let names: Vec<String> = cameras.iter().map(|(_, _, d, _)| d.clone()).collect();
                let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                let dropdown = gtk4::DropDown::from_strings(&refs);
                let current_idx = cameras
                    .iter()
                    .position(|(cid, cname, _, _)| {
                        if !node_name.is_empty() {
                            cname == node_name
                        } else {
                            cid == node_id
                        }
                    })
                    .unwrap_or(0);
                dropdown.set_selected(current_idx as u32);
                {
                    let app_rc = app_rc.clone();
                    let id = id.clone();
                    let cameras = cameras.clone();
                    dropdown.connect_selected_notify(move |dd| {
                        let idx = dd.selected() as usize;
                        let Some((node_id, node_name, _, _)) = cameras.get(idx).cloned() else {
                            return;
                        };
                        let mut app = app_rc.borrow_mut();
                        if let Some(src) = app.profile.source_mut(&id) {
                            if let SourceKind::Camera {
                                node_id: nid,
                                node_name: nname,
                                format,
                                controls,
                            } = &mut src.kind
                            {
                                if *nid != node_id || *nname != node_name {
                                    *nid = node_id;
                                    *nname = node_name.clone();
                                    *format = None;
                                    controls.clear();
                                }
                            }
                        }
                        app.commit_profile("Change Camera");
                    });
                }
                ui.inspector_box.append(&dropdown);

                let shared = {
                    let app = app_rc.borrow();
                    app.profile
                        .sources
                        .iter()
                        .filter(|s| {
                            s.id != id
                                && matches!(
                                    &s.kind,
                                    SourceKind::Camera {
                                        node_id: oid,
                                        node_name: oname,
                                        ..
                                    } if same_camera(*node_id, node_name, *oid, oname)
                                )
                        })
                        .count()
                };
                if shared > 0 {
                    let warn = gtk4::Label::new(Some(&format!(
                        "Shared with {} other source{}; last applied settings win.",
                        shared,
                        if shared == 1 { "" } else { "s" }
                    )));
                    warn.set_xalign(0.0);
                    warn.set_wrap(true);
                    warn.add_css_class("dim-label");
                    ui.inspector_box.append(&warn);
                }

                let format_summary = match format {
                    Some(f) => format!("{}×{} @ {} fps", f.width, f.height, f.fps),
                    None => "Auto".to_string(),
                };
                let custom = controls.len();
                let summary_text = if custom == 0 {
                    format!("Format: {format_summary} · No custom controls")
                } else {
                    format!(
                        "Format: {format_summary} · {custom} custom control{}",
                        if custom == 1 { "" } else { "s" }
                    )
                };
                let summary = gtk4::Label::new(Some(&summary_text));
                summary.set_xalign(0.0);
                summary.set_wrap(true);
                summary.add_css_class("dim-label");
                ui.inspector_box.append(&summary);

                let current_camera = cameras
                    .iter()
                    .find(|(cid, cname, _, _)| {
                        if !node_name.is_empty() {
                            cname == node_name
                        } else {
                            cid == node_id
                        }
                    })
                    .cloned();
                let device_path = current_camera
                    .as_ref()
                    .map(|(_, _, _, path)| path.clone())
                    .unwrap_or_default();
                let settings_btn = gtk4::Button::with_label("Camera Settings…");
                settings_btn.set_sensitive(!device_path.is_empty());
                if !device_path.is_empty() {
                    let app_rc = app_rc.clone();
                    let id = id.clone();
                    settings_btn.connect_clicked(move |_| {
                        open_camera_settings_dialog(&app_rc, &id, &device_path);
                    });
                }
                ui.inspector_box.append(&settings_btn);
                if current_camera.is_none() {
                    let missing = gtk4::Label::new(Some("Camera device not found"));
                    missing.set_xalign(0.0);
                    missing.add_css_class("dim-label");
                    ui.inspector_box.append(&missing);
                }
            }
        }
        SourceKind::AudioInput { .. } | SourceKind::AudioOutput { .. } => {}
    }
    let _ = (canvas_w, canvas_h);
}

fn notify_error(_app_rc: &Rc<RefCell<App>>, msg: &str) {
    if let Some(t) = ui_toast_overlay() {
        toast(&t, msg);
    } else {
        camerino_host::notify::notify("Camerino error", msg);
    }
}

fn same_camera(a_id: u32, a_name: &str, b_id: u32, b_name: &str) -> bool {
    if !a_name.is_empty() && !b_name.is_empty() {
        return a_name == b_name;
    }
    a_id != 0 && a_id == b_id
}

fn camera_control_group(name: &str) -> &'static str {
    match name {
        "brightness"
        | "contrast"
        | "saturation"
        | "hue"
        | "gamma"
        | "gain"
        | "sharpness"
        | "backlight_compensation" => "Image",
        "auto_exposure" | "exposure_time_absolute" | "exposure_dynamic_framerate" => "Exposure",
        "white_balance_automatic" | "white_balance_temperature" | "power_line_frequency" => {
            "White Balance"
        }
        "focus_absolute" | "focus_automatic_continuous" | "zoom_absolute" | "zoom_continuous" => {
            "Camera"
        }
        _ => "Other",
    }
}

enum CameraControlWidget {
    Integer {
        scale: gtk4::Scale,
        spin: gtk4::SpinButton,
        unit: gtk4::Label,
    },
    Boolean(gtk4::Switch),
    Menu {
        dropdown: gtk4::DropDown,
        choices: Vec<camera_v4l2::MenuChoice>,
    },
}

impl CameraControlWidget {
    fn set_sensitive(&self, sensitive: bool) {
        match self {
            Self::Integer { scale, spin, unit } => {
                scale.set_sensitive(sensitive);
                spin.set_sensitive(sensitive);
                unit.set_sensitive(sensitive);
            }
            Self::Boolean(sw) => sw.set_sensitive(sensitive),
            Self::Menu { dropdown, .. } => dropdown.set_sensitive(sensitive),
        }
    }

    fn set_raw_value(&self, control: &camera_v4l2::CameraControl, raw: i64) {
        match self {
            Self::Integer { scale, spin, .. } => {
                scale.set_value(raw as f64);
                spin.set_value(control.raw_to_display(raw));
                let tooltip = camera_integer_tooltip(control, raw);
                scale.set_tooltip_text(Some(&tooltip));
                spin.set_tooltip_text(Some(&tooltip));
            }
            Self::Boolean(sw) => sw.set_active(raw != 0),
            Self::Menu { dropdown, choices } => {
                let idx = choices.iter().position(|c| c.value == raw).unwrap_or(0);
                dropdown.set_selected(idx as u32);
            }
        }
    }
}

struct CameraControlUi {
    control: camera_v4l2::CameraControl,
    widget: CameraControlWidget,
    updating_ui: Rc<Cell<bool>>,
    reset_btn: gtk4::Button,
}

fn commit_camera_spin_edits(spins: &Rc<RefCell<Vec<gtk4::SpinButton>>>) {
    let spins = spins.borrow().clone();
    for spin in spins {
        spin.update();
    }
}

fn camera_integer_tooltip(control: &camera_v4l2::CameraControl, raw: i64) -> String {
    if control.display_spec().unit.is_empty() {
        format!(
            "Range {}..{} · step {}",
            control.min, control.max, control.step
        )
    } else {
        format!(
            "Raw V4L2 value: {raw} (range {}..{}, step {})",
            control.min, control.max, control.step
        )
    }
}

fn update_camera_controls_state(
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    defaults: &Rc<RefCell<HashMap<String, i64>>>,
    controls_ui: &Rc<RefCell<HashMap<String, CameraControlUi>>>,
) {
    let stored_controls = {
        let app = app_rc.borrow();
        match app.profile.source(source_id).map(|s| &s.kind) {
            Some(SourceKind::Camera { controls, .. }) => controls.clone(),
            _ => return,
        }
    };
    let defaults_map = defaults.borrow();
    let effective = |name: &str| -> i64 {
        stored_controls
            .get(name)
            .copied()
            .or_else(|| defaults_map.get(name).copied())
            .unwrap_or(0)
    };
    let inactive = |name: &str| -> bool {
        match name {
            "white_balance_temperature" => effective("white_balance_automatic") != 0,
            "exposure_time_absolute" => effective("auto_exposure") != 1,
            "focus_absolute" => effective("focus_automatic_continuous") != 0,
            _ => false,
        }
    };
    let ui = controls_ui.borrow();
    for (name, row) in ui.iter() {
        let is_inactive = inactive(name);
        row.widget.set_sensitive(!is_inactive);
        let has_override = stored_controls.contains_key(name);
        let effective_value = effective(name);
        row.reset_btn.set_sensitive(
            !is_inactive && (has_override || effective_value != row.control.default_value),
        );
    }
}

fn reset_camera_parameter(
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    device_path: &str,
    name: &str,
    control: &camera_v4l2::CameraControl,
    defaults: &Rc<RefCell<HashMap<String, i64>>>,
    controls_ui: &Rc<RefCell<HashMap<String, CameraControlUi>>>,
) {
    let default_value = control.default_value;
    let mut map = BTreeMap::new();
    map.insert(name.to_string(), default_value);
    if let Err(e) = camera_v4l2::apply(device_path, &map) {
        notify_error(app_rc, &e);
    }
    {
        let mut app = app_rc.borrow_mut();
        let had_override = if let Some(src) = app.profile.source_mut(source_id) {
            if let SourceKind::Camera { controls, .. } = &mut src.kind {
                controls.remove(name).is_some()
            } else {
                false
            }
        } else {
            false
        };
        if had_override {
            app.apply_live("Reset Camera Setting", None);
        }
    }
    defaults
        .borrow_mut()
        .insert(name.to_string(), default_value);
    {
        let ui = controls_ui.borrow();
        if let Some(row) = ui.get(name) {
            row.updating_ui.set(true);
            row.widget.set_raw_value(control, default_value);
            row.updating_ui.set(false);
        }
    }
    update_camera_controls_state(app_rc, source_id, defaults, controls_ui);
}

fn open_camera_settings_dialog(app_rc: &Rc<RefCell<App>>, source_id: &str, device_path: &str) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let capabilities = match camera_v4l2::query(device_path) {
        Ok(caps) => caps,
        Err(e) => {
            notify_error(app_rc, &format!("Could not query camera: {e}"));
            return;
        }
    };
    let (mut stored_format, node_id, node_name) = {
        let app = app_rc.borrow();
        match app.profile.source(source_id).map(|s| &s.kind) {
            Some(SourceKind::Camera {
                node_id,
                node_name,
                format,
                ..
            }) => (*format, *node_id, node_name.clone()),
            _ => return,
        }
    };

    let mut notice: Option<String> = None;
    if let Some(f) = stored_format {
        if !capabilities.supports_format(f.width, f.height, f.fps) {
            notice = Some(format!(
                "Saved format {}×{} @ {} fps is not supported by this camera; using Auto.",
                f.width, f.height, f.fps
            ));
            stored_format = None;
            {
                let mut app = app_rc.borrow_mut();
                if let Some(src) = app.profile.source_mut(source_id) {
                    if let SourceKind::Camera { format, .. } = &mut src.kind {
                        *format = None;
                    }
                }
                app.commit_profile_raw();
            }
        }
    }

    let defaults: Rc<RefCell<HashMap<String, i64>>> = Rc::new(RefCell::new(
        capabilities
            .controls
            .iter()
            .map(|c| (c.name.clone(), c.current_value))
            .collect(),
    ));
    let controls_ui: Rc<RefCell<HashMap<String, CameraControlUi>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let camera_spins: Rc<RefCell<Vec<gtk4::SpinButton>>> = Rc::new(RefCell::new(Vec::new()));
    let reset_in_progress = Rc::new(Cell::new(false));

    let shared = {
        let app = app_rc.borrow();
        app.profile
            .sources
            .iter()
            .filter(|s| {
                s.id != source_id
                    && matches!(
                        &s.kind,
                        SourceKind::Camera {
                            node_id: oid,
                            node_name: oname,
                            ..
                        } if same_camera(node_id, &node_name, *oid, oname)
                    )
            })
            .count()
    };

    let window = gtk4::Window::builder()
        .title("Camera Settings")
        .transient_for(&parent)
        .modal(true)
        .default_width(560)
        .default_height(680)
        .build();
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(12);
    root.set_margin_bottom(12);
    root.set_margin_start(12);
    root.set_margin_end(12);

    if let Some(msg) = &notice {
        let lbl = gtk4::Label::new(Some(msg));
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.add_css_class("dim-label");
        root.append(&lbl);
    }
    if shared > 0 {
        let lbl = gtk4::Label::new(Some(&format!(
            "Shared with {} other source{}; last applied settings win.",
            shared,
            if shared == 1 { "" } else { "s" }
        )));
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.add_css_class("dim-label");
        root.append(&lbl);
    }

    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_vexpand(true);
    scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    scroller.set_overlay_scrolling(false);
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    scroller.set_child(Some(&content));

    // Format section: resolution and frame rate.
    let format_heading = gtk4::Label::new(Some("Format"));
    format_heading.set_xalign(0.0);
    format_heading.add_css_class("heading");
    content.append(&format_heading);

    let format_options = capabilities.formats.clone();
    let mut res_names = vec!["Auto".to_string()];
    for f in &format_options {
        res_names.push(format!("{}×{}", f.width, f.height));
    }
    let res_refs: Vec<&str> = res_names.iter().map(String::as_str).collect();
    let res_dd = gtk4::DropDown::from_strings(&res_refs);
    let res_idx = stored_format
        .and_then(|f| {
            format_options
                .iter()
                .position(|o| o.width == f.width && o.height == f.height)
        })
        .map(|i| i + 1)
        .unwrap_or(0);
    res_dd.set_selected(res_idx as u32);

    let init_fps_labels: Vec<String> = if res_idx > 0 {
        format_options[res_idx - 1]
            .fps
            .iter()
            .map(|f| format!("{f} fps"))
            .collect()
    } else {
        Vec::new()
    };
    let init_fps_refs: Vec<&str> = if init_fps_labels.is_empty() {
        vec!["Auto"]
    } else {
        init_fps_labels.iter().map(String::as_str).collect()
    };
    let fps_dd = gtk4::DropDown::from_strings(&init_fps_refs);
    let fps_sensitive = res_idx > 0 && !format_options[res_idx - 1].fps.is_empty();
    fps_dd.set_sensitive(fps_sensitive);
    if res_idx > 0 {
        if let Some(f) = stored_format {
            let sel = format_options[res_idx - 1]
                .fps
                .iter()
                .position(|&fps| fps == f.fps)
                .unwrap_or(0);
            fps_dd.set_selected(sel as u32);
        }
    }
    let updating = Rc::new(Cell::new(false));
    {
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        let format_options = format_options.clone();
        let fps_dd = fps_dd.clone();
        let updating = updating.clone();
        res_dd.connect_selected_notify(move |dd| {
            if updating.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let selected = if idx == 0 || idx > format_options.len() {
                None
            } else {
                Some(format_options[idx - 1].clone())
            };
            let (fps_labels, chosen_fps, sensitive) = match &selected {
                Some(opt) if !opt.fps.is_empty() => (
                    opt.fps
                        .iter()
                        .map(|f| format!("{f} fps"))
                        .collect::<Vec<_>>(),
                    Some(opt.fps[0]),
                    true,
                ),
                Some(_) => (vec!["Auto".to_string()], None, false),
                None => (vec!["Auto".to_string()], None, false),
            };
            let refs: Vec<&str> = fps_labels.iter().map(String::as_str).collect();
            updating.set(true);
            fps_dd.set_model(Some(&gtk4::StringList::new(&refs)));
            fps_dd.set_selected(0);
            fps_dd.set_sensitive(sensitive);
            updating.set(false);
            let new_format = match (&selected, chosen_fps) {
                (Some(opt), Some(fps)) => Some(CameraFormat {
                    width: opt.width,
                    height: opt.height,
                    fps,
                }),
                _ => None,
            };
            let mut app = app_rc.borrow_mut();
            if let Some(src) = app.profile.source_mut(&source_id) {
                if let SourceKind::Camera { format, .. } = &mut src.kind {
                    *format = new_format;
                }
            }
            app.apply_live("Change Camera Format", None);
        });
    }
    {
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        let format_options = format_options.clone();
        let res_dd = res_dd.clone();
        let updating = updating.clone();
        fps_dd.connect_selected_notify(move |dd| {
            if updating.get() {
                return;
            }
            let res_idx = res_dd.selected() as usize;
            if res_idx == 0 || res_idx > format_options.len() {
                return;
            }
            let opt = &format_options[res_idx - 1];
            let fps_idx = dd.selected() as usize;
            let Some(&fps) = opt.fps.get(fps_idx) else {
                return;
            };
            let mut app = app_rc.borrow_mut();
            if let Some(src) = app.profile.source_mut(&source_id) {
                if let SourceKind::Camera { format, .. } = &mut src.kind {
                    *format = Some(CameraFormat {
                        width: opt.width,
                        height: opt.height,
                        fps,
                    });
                }
            }
            app.apply_live("Change Camera Format", None);
        });
    }
    let format_grid = helper_grid();
    attach_row(&format_grid, 0, "Resolution", &res_dd);
    attach_row(&format_grid, 1, "Frame rate", &fps_dd);
    content.append(&format_grid);

    let stored_controls: BTreeMap<String, i64> = {
        let app = app_rc.borrow();
        match app.profile.source(source_id).map(|s| &s.kind) {
            Some(SourceKind::Camera { controls, .. }) => controls.clone(),
            _ => BTreeMap::new(),
        }
    };

    const GROUPS: [&str; 5] = ["Image", "Exposure", "White Balance", "Camera", "Other"];
    for group in GROUPS {
        let group_controls: Vec<&camera_v4l2::CameraControl> = capabilities
            .controls
            .iter()
            .filter(|c| camera_control_group(&c.name) == group)
            .collect();
        if group_controls.is_empty() {
            continue;
        }
        let heading = gtk4::Label::new(Some(group));
        heading.set_xalign(0.0);
        heading.add_css_class("heading");
        content.append(&heading);

        for control in group_controls {
            let kind = control.kind.clone();
            if matches!(&kind, camera_v4l2::ControlKind::Menu(choices) if choices.is_empty()) {
                continue;
            }
            let name = control.name.clone();
            let control_def = (*control).clone();
            let effective = stored_controls
                .get(&name)
                .copied()
                .unwrap_or(control.current_value);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let label = gtk4::Label::new(Some(&camera_v4l2::control_label(&name)));
            label.set_xalign(0.0);
            label.set_width_chars(24);
            row.append(&label);
            let updating_ui = Rc::new(Cell::new(false));

            let widget = match kind {
                camera_v4l2::ControlKind::Boolean => {
                    let sw = gtk4::Switch::new();
                    sw.set_active(effective != 0);
                    sw.set_halign(gtk4::Align::End);
                    sw.set_hexpand(true);
                    {
                        let app_rc = app_rc.clone();
                        let source_id = source_id.to_string();
                        let name = name.clone();
                        let defaults = defaults.clone();
                        let controls_ui = controls_ui.clone();
                        let updating_ui = updating_ui.clone();
                        sw.connect_state_set(move |_, active| {
                            if updating_ui.get() {
                                return glib::Propagation::Proceed;
                            }
                            {
                                let mut app = app_rc.borrow_mut();
                                if let Some(src) = app.profile.source_mut(&source_id) {
                                    if let SourceKind::Camera { controls, .. } = &mut src.kind {
                                        controls.insert(name.clone(), if active { 1 } else { 0 });
                                    }
                                }
                                let key = format!("camera-setting:{source_id}:{name}");
                                app.apply_live("Change Camera Setting", Some(&key));
                            }
                            update_camera_controls_state(
                                &app_rc,
                                &source_id,
                                &defaults,
                                &controls_ui,
                            );
                            glib::Propagation::Proceed
                        });
                    }
                    row.append(&sw);
                    CameraControlWidget::Boolean(sw)
                }
                camera_v4l2::ControlKind::Integer => {
                    let step = control.step.max(1);
                    let scale = gtk4::Scale::with_range(
                        gtk4::Orientation::Horizontal,
                        control.min as f64,
                        control.max as f64,
                        step as f64,
                    );
                    scale.set_draw_value(false);
                    scale.set_hexpand(true);
                    scale.set_value(effective as f64);
                    let spec = control.display_spec();
                    let spin = gtk4::SpinButton::with_range(spec.min, spec.max, spec.step);
                    spin.set_digits(spec.digits);
                    spin.set_update_policy(gtk4::SpinButtonUpdatePolicy::Always);
                    spin.set_width_chars(8);
                    spin.set_halign(gtk4::Align::End);
                    spin.set_value(control.raw_to_display(effective));
                    let tooltip = camera_integer_tooltip(control, effective);
                    scale.set_tooltip_text(Some(&tooltip));
                    spin.set_tooltip_text(Some(&tooltip));
                    let unit_lbl = gtk4::Label::new(Some(spec.unit));
                    unit_lbl.set_xalign(0.0);
                    unit_lbl.set_width_chars(2);
                    unit_lbl.set_visible(!spec.unit.is_empty());
                    camera_spins.borrow_mut().push(spin.clone());
                    break_coalesce_on_focus_leave(&scale, app_rc);
                    break_coalesce_on_focus_leave(&spin, app_rc);
                    spin.connect_input(|s| {
                        let text = s.text();
                        let normalized = text.trim().replace(',', ".");
                        let parsed = normalized.parse::<f64>().ok().filter(|v| v.is_finite());
                        Some(Ok(parsed.unwrap_or_else(|| s.value())))
                    });
                    {
                        let app_rc = app_rc.clone();
                        let source_id = source_id.to_string();
                        let name = name.clone();
                        let control = control_def.clone();
                        let spin_sync = spin.clone();
                        let updating_ui = updating_ui.clone();
                        let defaults = defaults.clone();
                        let controls_ui = controls_ui.clone();
                        scale.connect_value_changed(move |s| {
                            if updating_ui.get() {
                                return;
                            }
                            let min = control.min as f64;
                            let step = control.step.max(1) as f64;
                            let raw = min + ((s.value() - min) / step).round() * step;
                            let value = raw.round() as i64;
                            let changed = {
                                let mut app = app_rc.borrow_mut();
                                let changed = if let Some(src) = app.profile.source_mut(&source_id)
                                {
                                    if let SourceKind::Camera { controls, .. } = &mut src.kind {
                                        let prev = controls.insert(name.clone(), value);
                                        prev != Some(value)
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                };
                                if changed {
                                    let key = format!("camera-setting:{source_id}:{name}:slider");
                                    app.apply_live("Change Camera Setting", Some(&key));
                                }
                                changed
                            };
                            let _ = changed;
                            let tooltip = camera_integer_tooltip(&control, value);
                            s.set_tooltip_text(Some(&tooltip));
                            updating_ui.set(true);
                            spin_sync.set_value(control.raw_to_display(value));
                            updating_ui.set(false);
                            spin_sync.set_tooltip_text(Some(&tooltip));
                            update_camera_controls_state(
                                &app_rc,
                                &source_id,
                                &defaults,
                                &controls_ui,
                            );
                        });
                    }
                    {
                        let app_rc = app_rc.clone();
                        let source_id = source_id.to_string();
                        let name = name.clone();
                        let control = control_def.clone();
                        let scale_sync = scale.clone();
                        let updating_ui = updating_ui.clone();
                        let defaults = defaults.clone();
                        let controls_ui = controls_ui.clone();
                        spin.connect_value_changed(move |s| {
                            if updating_ui.get() {
                                return;
                            }
                            let raw = control.display_to_raw(s.value());
                            let changed = {
                                let mut app = app_rc.borrow_mut();
                                let changed = if let Some(src) = app.profile.source_mut(&source_id)
                                {
                                    if let SourceKind::Camera { controls, .. } = &mut src.kind {
                                        let prev = controls.insert(name.clone(), raw);
                                        prev != Some(raw)
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                };
                                if changed {
                                    let key = format!("camera-setting:{source_id}:{name}:spin");
                                    app.apply_live("Change Camera Setting", Some(&key));
                                }
                                changed
                            };
                            let _ = changed;
                            let tooltip = camera_integer_tooltip(&control, raw);
                            updating_ui.set(true);
                            scale_sync.set_value(raw as f64);
                            s.set_value(control.raw_to_display(raw));
                            updating_ui.set(false);
                            scale_sync.set_tooltip_text(Some(&tooltip));
                            s.set_tooltip_text(Some(&tooltip));
                            update_camera_controls_state(
                                &app_rc,
                                &source_id,
                                &defaults,
                                &controls_ui,
                            );
                        });
                    }
                    row.append(&scale);
                    row.append(&spin);
                    row.append(&unit_lbl);
                    CameraControlWidget::Integer {
                        scale,
                        spin,
                        unit: unit_lbl,
                    }
                }
                camera_v4l2::ControlKind::Menu(choices) => {
                    let labels: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
                    let dd = gtk4::DropDown::from_strings(&labels);
                    let selected = choices
                        .iter()
                        .position(|c| c.value == effective)
                        .unwrap_or(0);
                    dd.set_selected(selected as u32);
                    dd.set_hexpand(true);
                    {
                        let app_rc = app_rc.clone();
                        let source_id = source_id.to_string();
                        let name = name.clone();
                        let defaults = defaults.clone();
                        let controls_ui = controls_ui.clone();
                        let updating_ui = updating_ui.clone();
                        let choices = choices.clone();
                        dd.connect_selected_notify(move |dd| {
                            if updating_ui.get() {
                                return;
                            }
                            let idx = dd.selected() as usize;
                            let Some(choice) = choices.get(idx).cloned() else {
                                return;
                            };
                            {
                                let mut app = app_rc.borrow_mut();
                                if let Some(src) = app.profile.source_mut(&source_id) {
                                    if let SourceKind::Camera { controls, .. } = &mut src.kind {
                                        controls.insert(name.clone(), choice.value);
                                    }
                                }
                                let key = format!("camera-setting:{source_id}:{name}");
                                app.apply_live("Change Camera Setting", Some(&key));
                            }
                            update_camera_controls_state(
                                &app_rc,
                                &source_id,
                                &defaults,
                                &controls_ui,
                            );
                        });
                    }
                    row.append(&dd);
                    CameraControlWidget::Menu {
                        dropdown: dd,
                        choices,
                    }
                }
            };

            let reset_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
            reset_btn.add_css_class("flat");
            reset_btn.set_tooltip_text(Some(&format!(
                "Reset {} to default",
                camera_v4l2::control_label(&name)
            )));
            reset_btn.set_focus_on_click(false);
            reset_btn.set_valign(gtk4::Align::Center);
            row.append(&reset_btn);
            controls_ui.borrow_mut().insert(
                name.clone(),
                CameraControlUi {
                    control: control_def.clone(),
                    widget,
                    updating_ui,
                    reset_btn: reset_btn.clone(),
                },
            );
            {
                let app_rc = app_rc.clone();
                let source_id = source_id.to_string();
                let device_path = device_path.to_string();
                let name = name.clone();
                let control = control_def.clone();
                let defaults = defaults.clone();
                let controls_ui = controls_ui.clone();
                reset_btn.connect_clicked(move |_| {
                    reset_camera_parameter(
                        &app_rc,
                        &source_id,
                        &device_path,
                        &name,
                        &control,
                        &defaults,
                        &controls_ui,
                    );
                });
            }
            content.append(&row);
        }
    }
    update_camera_controls_state(app_rc, source_id, &defaults, &controls_ui);
    root.append(&scroller);

    let button_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let reset_btn = gtk4::Button::with_label("Reset to defaults");
    reset_btn.set_focus_on_click(false);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let close_btn = gtk4::Button::with_label("Close");
    button_row.append(&reset_btn);
    button_row.append(&spacer);
    button_row.append(&close_btn);
    {
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        let device_path = device_path.to_string();
        let reset_in_progress = reset_in_progress.clone();
        let reset_manual: Vec<(String, i64)> = capabilities
            .controls
            .iter()
            .map(|c| {
                let value = match c.name.as_str() {
                    "white_balance_automatic" | "focus_automatic_continuous" => 0,
                    "auto_exposure" => 1,
                    _ => c.default_value,
                };
                (c.name.clone(), value)
            })
            .collect();
        let reset_auto: Vec<(String, i64)> = capabilities
            .controls
            .iter()
            .filter(|c| {
                matches!(
                    c.name.as_str(),
                    "white_balance_automatic" | "focus_automatic_continuous" | "auto_exposure"
                )
            })
            .map(|c| (c.name.clone(), c.default_value))
            .collect();
        let window = window.clone();
        reset_btn.connect_clicked(move |_| {
            reset_in_progress.set(true);
            let mut manual_map = BTreeMap::new();
            for (name, value) in &reset_manual {
                manual_map.insert(name.clone(), *value);
            }
            if let Err(e) = camera_v4l2::apply(&device_path, &manual_map) {
                notify_error(&app_rc, &e);
            }
            let mut auto_map = BTreeMap::new();
            for (name, value) in &reset_auto {
                auto_map.insert(name.clone(), *value);
            }
            if !auto_map.is_empty() {
                if let Err(e) = camera_v4l2::apply(&device_path, &auto_map) {
                    notify_error(&app_rc, &e);
                }
            }
            {
                let mut app = app_rc.borrow_mut();
                if let Some(src) = app.profile.source_mut(&source_id) {
                    if let SourceKind::Camera {
                        format, controls, ..
                    } = &mut src.kind
                    {
                        *format = None;
                        controls.clear();
                    }
                }
                app.commit_profile("Reset Camera Settings");
            }
            window.close();
        });
    }
    {
        let window = window.clone();
        let camera_spins = camera_spins.clone();
        close_btn.connect_clicked(move |_| {
            commit_camera_spin_edits(&camera_spins);
            window.close();
        });
    }
    {
        let app_rc = app_rc.clone();
        let camera_spins = camera_spins.clone();
        let reset_in_progress = reset_in_progress.clone();
        window.connect_close_request(move |_| {
            if reset_in_progress.get() {
                return glib::Propagation::Proceed;
            }
            commit_camera_spin_edits(&camera_spins);
            let mut app = app_rc.borrow_mut();
            app.commit_profile_raw();
            glib::Propagation::Proceed
        });
    }
    root.append(&button_row);

    window.set_child(Some(&root));
    window.present();
}

fn open_filters_dialog(app_rc: &Rc<RefCell<App>>, channel_id: &str) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let window = gtk4::Window::builder()
        .title("Audio Filters")
        .transient_for(&parent)
        .modal(true)
        .default_width(520)
        .default_height(560)
        .build();
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(12);
    root.set_margin_bottom(12);
    root.set_margin_start(12);
    root.set_margin_end(12);
    let add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let add_gate = gtk4::Button::with_label("+ Noise Gate");
    let add_rn = gtk4::Button::with_label("+ Noise Suppression");
    let add_comp = gtk4::Button::with_label("+ Compressor");
    add_row.append(&add_gate);
    add_row.append(&add_rn);
    add_row.append(&add_comp);
    root.append(&add_row);
    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_vexpand(true);
    scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    scroller.set_child(Some(&list_box));
    root.append(&scroller);
    let close = gtk4::Button::with_label("Close");
    close.set_halign(gtk4::Align::End);
    root.append(&close);
    window.set_child(Some(&root));

    {
        let app_rc = app_rc.clone();
        let list_box = list_box.clone();
        let channel_id = channel_id.to_string();
        add_gate.connect_clicked(move |_| {
            app_rc
                .borrow_mut()
                .add_filter_to_channel(&channel_id, FilterConfig::new_noise_gate());
            rebuild_filter_rows(&app_rc, &list_box, &channel_id);
        });
    }
    {
        let app_rc = app_rc.clone();
        let list_box = list_box.clone();
        let channel_id = channel_id.to_string();
        add_rn.connect_clicked(move |_| {
            app_rc
                .borrow_mut()
                .add_filter_to_channel(&channel_id, FilterConfig::new_noise_suppression());
            rebuild_filter_rows(&app_rc, &list_box, &channel_id);
        });
    }
    {
        let app_rc = app_rc.clone();
        let list_box = list_box.clone();
        let channel_id = channel_id.to_string();
        add_comp.connect_clicked(move |_| {
            app_rc
                .borrow_mut()
                .add_filter_to_channel(&channel_id, FilterConfig::new_compressor());
            rebuild_filter_rows(&app_rc, &list_box, &channel_id);
        });
    }
    {
        let window = window.clone();
        close.connect_clicked(move |_| window.close());
    }
    rebuild_filter_rows(app_rc, &list_box, channel_id);
    window.present();
}

fn rebuild_filter_rows(app_rc: &Rc<RefCell<App>>, container: &gtk4::Box, channel_id: &str) {
    clear_box(container);
    let filters = {
        let app = app_rc.borrow();
        app.profile
            .audio_channels
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| c.filters.clone())
            .unwrap_or_default()
    };
    if filters.is_empty() {
        let hint = gtk4::Label::new(Some("No filters yet. Add one above."));
        hint.add_css_class("dim-label");
        container.append(&hint);
        return;
    }
    for (idx, filter) in filters.iter().enumerate() {
        let frame = gtk4::Frame::new(None);
        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        vbox.set_margin_top(8);
        vbox.set_margin_bottom(8);
        vbox.set_margin_start(8);
        vbox.set_margin_end(8);
        let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title = gtk4::Label::new(Some(filter.kind_name()));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        title.set_hexpand(true);
        let up = gtk4::Button::from_icon_name("go-up-symbolic");
        let down = gtk4::Button::from_icon_name("go-down-symbolic");
        let remove = gtk4::Button::from_icon_name("user-trash-symbolic");
        up.set_sensitive(idx > 0);
        down.set_sensitive(idx + 1 < filters.len());
        header.append(&title);
        header.append(&up);
        header.append(&down);
        header.append(&remove);
        vbox.append(&header);

        let enabled = match filter {
            FilterConfig::NoiseGate { enabled, .. }
            | FilterConfig::NoiseSuppression { enabled }
            | FilterConfig::Compressor { enabled, .. } => *enabled,
        };
        let en_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let en_lbl = gtk4::Label::new(Some("Enabled"));
        en_lbl.set_xalign(0.0);
        en_lbl.set_hexpand(true);
        let en_switch = gtk4::Switch::new();
        en_switch.set_active(enabled);
        en_row.append(&en_lbl);
        en_row.append(&en_switch);
        vbox.append(&en_row);
        {
            let app_rc = app_rc.clone();
            let cid = channel_id.to_string();
            en_switch.connect_state_set(move |_, active| {
                let mut app = app_rc.borrow_mut();
                if let Some(ch) = app.profile.audio_channels.iter_mut().find(|c| c.id == cid) {
                    if let Some(f) = ch.filters.get_mut(idx) {
                        match f {
                            FilterConfig::NoiseGate { enabled, .. }
                            | FilterConfig::NoiseSuppression { enabled }
                            | FilterConfig::Compressor { enabled, .. } => *enabled = active,
                        }
                    }
                }
                app.apply_live("Toggle Audio Filter", None);
                glib::Propagation::Proceed
            });
        }

        match filter {
            FilterConfig::NoiseGate {
                threshold_db,
                attack_ms,
                release_ms,
                ..
            } => {
                let grid = helper_grid();
                let p1 = spin_new(-80.0, 0.0, 0.5, 1);
                p1.set_value(*threshold_db as f64);
                attach_row(&grid, 0, "Threshold (dB)", &p1);
                let p2 = spin_new(0.0, 500.0, 1.0, 1);
                p2.set_value(*attack_ms as f64);
                attach_row(&grid, 1, "Attack (ms)", &p2);
                let p3 = spin_new(0.0, 2000.0, 5.0, 1);
                p3.set_value(*release_ms as f64);
                attach_row(&grid, 2, "Release (ms)", &p3);
                for (field, spin) in [(0, p1), (1, p2), (2, p3)] {
                    break_coalesce_on_focus_leave(&spin, app_rc);
                    let app_rc = app_rc.clone();
                    let cid = channel_id.to_string();
                    spin.connect_value_changed(move |s| {
                        let v = s.value() as f32;
                        let mut app = app_rc.borrow_mut();
                        if let Some(ch) =
                            app.profile.audio_channels.iter_mut().find(|c| c.id == cid)
                        {
                            if let Some(FilterConfig::NoiseGate {
                                threshold_db,
                                attack_ms,
                                release_ms,
                                ..
                            }) = ch.filters.get_mut(idx)
                            {
                                match field {
                                    0 => *threshold_db = v,
                                    1 => *attack_ms = v,
                                    _ => *release_ms = v,
                                }
                            }
                        }
                        let key = format!("filter-gate:{cid}:{idx}:{field}");
                        app.apply_live("Edit Audio Filter", Some(&key));
                    });
                }
                vbox.append(&grid);
            }
            FilterConfig::NoiseSuppression { .. } => {
                let lbl = gtk4::Label::new(Some("RNNoise speech denoising (48 kHz)"));
                lbl.set_xalign(0.0);
                lbl.add_css_class("dim-label");
                vbox.append(&lbl);
            }
            FilterConfig::Compressor {
                threshold_db,
                ratio,
                attack_ms,
                release_ms,
                makeup_db,
                ..
            } => {
                let grid = helper_grid();
                let p1 = spin_new(-80.0, 0.0, 0.5, 1);
                p1.set_value(*threshold_db as f64);
                attach_row(&grid, 0, "Threshold (dB)", &p1);
                let p2 = spin_new(1.0, 20.0, 0.1, 1);
                p2.set_value(*ratio as f64);
                attach_row(&grid, 1, "Ratio", &p2);
                let p3 = spin_new(0.0, 500.0, 1.0, 1);
                p3.set_value(*attack_ms as f64);
                attach_row(&grid, 2, "Attack (ms)", &p3);
                let p4 = spin_new(0.0, 3000.0, 5.0, 1);
                p4.set_value(*release_ms as f64);
                attach_row(&grid, 3, "Release (ms)", &p4);
                let p5 = spin_new(-12.0, 24.0, 0.5, 1);
                p5.set_value(*makeup_db as f64);
                attach_row(&grid, 4, "Make-up (dB)", &p5);
                for (field, spin) in [(0, p1), (1, p2), (2, p3), (3, p4), (4, p5)] {
                    break_coalesce_on_focus_leave(&spin, app_rc);
                    let app_rc = app_rc.clone();
                    let cid = channel_id.to_string();
                    spin.connect_value_changed(move |s| {
                        let v = s.value() as f32;
                        let mut app = app_rc.borrow_mut();
                        if let Some(ch) =
                            app.profile.audio_channels.iter_mut().find(|c| c.id == cid)
                        {
                            if let Some(FilterConfig::Compressor {
                                threshold_db,
                                ratio,
                                attack_ms,
                                release_ms,
                                makeup_db,
                                ..
                            }) = ch.filters.get_mut(idx)
                            {
                                match field {
                                    0 => *threshold_db = v,
                                    1 => *ratio = v,
                                    2 => *attack_ms = v,
                                    3 => *release_ms = v,
                                    _ => *makeup_db = v,
                                }
                            }
                        }
                        let key = format!("filter-comp:{cid}:{idx}:{field}");
                        app.apply_live("Edit Audio Filter", Some(&key));
                    });
                }
                vbox.append(&grid);
            }
        }

        {
            let app_rc = app_rc.clone();
            let cid = channel_id.to_string();
            let container = container.clone();
            up.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    if let Some(ch) = app.profile.audio_channels.iter_mut().find(|c| c.id == cid) {
                        if idx > 0 && idx < ch.filters.len() {
                            ch.filters.swap(idx, idx - 1);
                        }
                    }
                    app.apply_live("Reorder Audio Filter", None);
                }
                rebuild_filter_rows(&app_rc, &container, &cid);
            });
        }
        {
            let app_rc = app_rc.clone();
            let cid = channel_id.to_string();
            let container = container.clone();
            down.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    if let Some(ch) = app.profile.audio_channels.iter_mut().find(|c| c.id == cid) {
                        if idx + 1 < ch.filters.len() {
                            ch.filters.swap(idx, idx + 1);
                        }
                    }
                    app.apply_live("Reorder Audio Filter", None);
                }
                rebuild_filter_rows(&app_rc, &container, &cid);
            });
        }
        {
            let app_rc = app_rc.clone();
            let cid = channel_id.to_string();
            let container = container.clone();
            remove.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    if let Some(ch) = app.profile.audio_channels.iter_mut().find(|c| c.id == cid) {
                        if idx < ch.filters.len() {
                            ch.filters.remove(idx);
                        }
                    }
                    app.apply_live("Remove Audio Filter", None);
                }
                rebuild_filter_rows(&app_rc, &container, &cid);
            });
        }
        frame.set_child(Some(&vbox));
        container.append(&frame);
    }
}

fn open_stinger_dialog(app_rc: &Rc<RefCell<App>>) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let (path, point_ms, audio) = {
        let app = app_rc.borrow();
        (
            app.profile.transitions.stinger_path.clone(),
            app.profile.transitions.stinger_transition_point_ms,
            app.profile.transitions.stinger_audio,
        )
    };
    let window = gtk4::Window::builder()
        .title("Stinger Transition")
        .transient_for(&parent)
        .modal(true)
        .default_width(460)
        .resizable(false)
        .build();
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(14);
    root.set_margin_end(14);
    let grid = helper_grid();
    let file_entry = gtk4::Entry::new();
    file_entry.set_text(&path);
    file_entry.set_placeholder_text(Some("Video file (any format FFmpeg decodes)"));
    attach_row(&grid, 0, "File", &file_entry);
    break_coalesce_on_focus_leave(&file_entry, app_rc);
    let choose = gtk4::Button::with_label("Choose…");
    {
        let app_rc = app_rc.clone();
        let file_entry = file_entry.clone();
        choose.connect_clicked(move |_| {
            let file_entry2 = file_entry.clone();
            choose_file(&app_rc, "Choose stinger video", move |p| {
                file_entry2.set_text(&p.to_string_lossy());
            });
        });
    }
    grid.attach(&choose, 2, 0, 1, 1);
    let point_spin = spin_new(0.0, 60000.0, 10.0, 0);
    point_spin.set_value(point_ms as f64);
    attach_row(&grid, 1, "Transition point (ms)", &point_spin);
    break_coalesce_on_focus_leave(&point_spin, app_rc);
    let audio_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let audio_lbl = gtk4::Label::new(Some("Play stinger audio"));
    audio_lbl.set_xalign(0.0);
    audio_lbl.set_hexpand(true);
    let audio_switch = gtk4::Switch::new();
    audio_switch.set_active(audio);
    audio_row.append(&audio_lbl);
    audio_row.append(&audio_switch);
    {
        let app_rc = app_rc.clone();
        file_entry.connect_changed(move |e| {
            let mut app = app_rc.borrow_mut();
            app.profile.transitions.stinger_path = e.text().to_string();
            app.apply_live("Change Stinger Path", Some("stinger-path"));
        });
    }
    {
        let app_rc = app_rc.clone();
        point_spin.connect_value_changed(move |s| {
            let mut app = app_rc.borrow_mut();
            app.profile.transitions.stinger_transition_point_ms = s.value() as u32;
            app.apply_live("Change Stinger Point", Some("stinger-point"));
        });
    }
    {
        let app_rc = app_rc.clone();
        audio_switch.connect_state_set(move |_, active| {
            let mut app = app_rc.borrow_mut();
            app.profile.transitions.stinger_audio = active;
            app.apply_live("Toggle Stinger Audio", None);
            glib::Propagation::Proceed
        });
    }
    let close = gtk4::Button::with_label("Close");
    close.set_halign(gtk4::Align::End);
    {
        let window = window.clone();
        close.connect_clicked(move |_| window.close());
    }
    root.append(&grid);
    root.append(&audio_row);
    root.append(&close);
    window.set_child(Some(&root));
    window.present();
}

fn open_preferences(app_rc: &Rc<RefCell<App>>) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let (profile, global, profile_name, profiles, key_status) = {
        let mut app = app_rc.borrow_mut();
        let key_status = match app.migrate_stream_key_if_needed() {
            Ok(()) => secrets::exists_stream_key(&app.profile_name),
            Err(e) => Err(e),
        };
        (
            app.profile.clone(),
            app.global.clone(),
            app.profile_name.clone(),
            config::list_profiles(),
            key_status,
        )
    };

    let window = gtk4::Window::builder()
        .title("Camerino Preferences")
        .transient_for(&parent)
        .modal(true)
        .default_width(620)
        .default_height(760)
        .build();
    let root_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_vexpand(true);
    scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    content.set_margin_top(14);
    content.set_margin_bottom(14);
    content.set_margin_start(14);
    content.set_margin_end(14);

    // Profiles section
    let prof_title = gtk4::Label::new(Some("Profiles"));
    prof_title.add_css_class("heading");
    prof_title.set_xalign(0.0);
    content.append(&prof_title);
    let prof_grid = helper_grid();
    let prof_refs: Vec<&str> = profiles.iter().map(|s| s.as_str()).collect();
    let prof_dropdown = gtk4::DropDown::from_strings(&prof_refs);
    if let Some(idx) = profiles.iter().position(|p| p == &profile_name) {
        prof_dropdown.set_selected(idx as u32);
    }
    attach_row(&prof_grid, 0, "Active profile", &prof_dropdown);
    let prof_buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let switch_btn = gtk4::Button::with_label("Switch");
    let new_btn = gtk4::Button::with_label("New…");
    let dup_btn = gtk4::Button::with_label("Duplicate…");
    let rename_btn = gtk4::Button::with_label("Rename…");
    let delete_btn = gtk4::Button::with_label("Delete");
    prof_buttons.append(&switch_btn);
    prof_buttons.append(&new_btn);
    prof_buttons.append(&dup_btn);
    prof_buttons.append(&rename_btn);
    prof_buttons.append(&delete_btn);
    prof_grid.attach(&prof_buttons, 0, 1, 2, 1);
    content.append(&prof_grid);

    // Canvas
    let canvas_title = gtk4::Label::new(Some("Canvas"));
    canvas_title.add_css_class("heading");
    canvas_title.set_xalign(0.0);
    content.append(&canvas_title);
    let canvas_grid = helper_grid();
    let cw = spin_new(
        config::MIN_CANVAS_WIDTH as f64,
        config::MAX_CANVAS_WIDTH as f64,
        16.0,
        0,
    );
    cw.set_value(profile.canvas.width as f64);
    attach_row(&canvas_grid, 0, "Width", &cw);
    let ch = spin_new(
        config::MIN_CANVAS_HEIGHT as f64,
        config::MAX_CANVAS_HEIGHT as f64,
        16.0,
        0,
    );
    ch.set_value(profile.canvas.height as f64);
    attach_row(&canvas_grid, 1, "Height", &ch);
    let cfps = spin_new(
        config::MIN_CANVAS_FPS as f64,
        config::MAX_CANVAS_FPS as f64,
        1.0,
        0,
    );
    cfps.set_value(profile.canvas.fps as f64);
    attach_row(&canvas_grid, 2, "FPS", &cfps);
    content.append(&canvas_grid);

    // Output color (shared by Recording and Streaming)
    let color_title = gtk4::Label::new(Some("Output color"));
    color_title.add_css_class("heading");
    color_title.set_xalign(0.0);
    content.append(&color_title);
    let color_grid = helper_grid();
    let out_color_space = dropdown_from_options(ColorSpace::options(), |v| v.label());
    let out_color_space_idx = ColorSpace::options()
        .iter()
        .position(|value| *value == profile.color_space)
        .unwrap_or(0);
    out_color_space.set_selected(out_color_space_idx as u32);
    attach_row(&color_grid, 0, "Color space", &out_color_space);
    let out_color_range = dropdown_from_options(ColorRange::options(), |v| v.label());
    let out_color_range_idx = ColorRange::options()
        .iter()
        .position(|value| *value == profile.color_range)
        .unwrap_or(0);
    out_color_range.set_selected(out_color_range_idx as u32);
    attach_row(&color_grid, 1, "Color range", &out_color_range);
    let color_note = gtk4::Label::new(Some(
        "Shared by Recording and Streaming for GPU conversion and bitstream color metadata.",
    ));
    color_note.set_xalign(0.0);
    color_note.set_hexpand(true);
    color_note.set_wrap(true);
    color_note.add_css_class("dim-label");
    color_grid.attach(&color_note, 0, 2, 2, 1);
    content.append(&color_grid);

    // Recording
    let rec_title = gtk4::Label::new(Some("Recording"));
    rec_title.add_css_class("heading");
    rec_title.set_xalign(0.0);
    content.append(&rec_title);
    let rec_grid = helper_grid();
    let dir_entry = gtk4::Entry::new();
    dir_entry.set_text(&profile.recording.directory);
    dir_entry.set_placeholder_text(Some("~/Videos/camerino"));
    attach_row(&rec_grid, 0, "Directory", &dir_entry);
    let pattern_entry = gtk4::Entry::new();
    pattern_entry.set_text(&profile.recording.filename_pattern);
    attach_row(&rec_grid, 1, "Filename pattern", &pattern_entry);
    let codec_names = ["H.264 NVENC", "HEVC NVENC", "H.264 x264 (CPU)"];
    let codec_ids = ["h264_nvenc", "hevc_nvenc", "libx264"];
    let rec_codec = gtk4::DropDown::from_strings(&codec_names);
    let rec_codec_idx = codec_ids
        .iter()
        .position(|c| *c == profile.recording.codec)
        .unwrap_or(0);
    rec_codec.set_selected(rec_codec_idx as u32);
    attach_row(&rec_grid, 2, "Video codec", &rec_codec);
    let rec_cq = spin_new(0.0, 51.0, 1.0, 0);
    rec_cq.set_value(profile.recording.cq as f64);
    attach_row(&rec_grid, 3, "Quality (CQ/CRF)", &rec_cq);
    let rec_ab = spin_new(32.0, 512.0, 8.0, 0);
    rec_ab.set_value(profile.recording.audio_bitrate_kbps as f64);
    attach_row(&rec_grid, 4, "Audio bitrate (kbps)", &rec_ab);
    let rec_tracks_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rec_tracks_lbl = gtk4::Label::new(Some("Separate audio tracks"));
    rec_tracks_lbl.set_xalign(0.0);
    rec_tracks_lbl.set_hexpand(true);
    let rec_tracks = gtk4::Switch::new();
    rec_tracks.set_active(profile.recording.separate_audio_tracks);
    rec_tracks_row.append(&rec_tracks_lbl);
    rec_tracks_row.append(&rec_tracks);
    rec_grid.attach(&rec_tracks_row, 0, 5, 2, 1);
    let rec_stream_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rec_stream_lbl = gtk4::Label::new(Some("Use stream encoder while streaming"));
    rec_stream_lbl.set_xalign(0.0);
    rec_stream_lbl.set_hexpand(true);
    let rec_stream = gtk4::Switch::new();
    rec_stream.set_active(profile.recording.use_stream_encoder);
    rec_stream_row.append(&rec_stream_lbl);
    rec_stream_row.append(&rec_stream);
    rec_grid.attach(&rec_stream_row, 0, 6, 2, 1);
    let rec_stream_note = gtk4::Label::new(Some(
        "While a stream is active, recording reuses its video encoding and follows the stream's codec, bitrate, keyframe interval and encoder options.",
    ));
    rec_stream_note.set_xalign(0.0);
    rec_stream_note.set_hexpand(true);
    rec_stream_note.set_wrap(true);
    rec_stream_note.add_css_class("dim-label");
    rec_grid.attach(&rec_stream_note, 0, 7, 2, 1);
    let rec_split_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rec_split_lbl = gtk4::Label::new(Some("Split recording when stream bitrate adapts"));
    rec_split_lbl.set_xalign(0.0);
    rec_split_lbl.set_hexpand(true);
    let rec_split = gtk4::Switch::new();
    rec_split.set_active(profile.recording.split_on_stream_bitrate_change);
    rec_split_row.append(&rec_split_lbl);
    rec_split_row.append(&rec_split);
    rec_grid.attach(&rec_split_row, 0, 8, 2, 1);
    let rec_split_note = gtk4::Label::new(Some(
        "While recording reuses the stream encoder, each adaptive bitrate change finishes the current file and opens a new one at the next keyframe instead of suspending adjustments.",
    ));
    rec_split_note.set_xalign(0.0);
    rec_split_note.set_hexpand(true);
    rec_split_note.set_wrap(true);
    rec_split_note.add_css_class("dim-label");
    rec_grid.attach(&rec_split_note, 0, 9, 2, 1);
    let rec_auto_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rec_auto_lbl = gtk4::Label::new(Some("Record automatically while streaming"));
    rec_auto_lbl.set_xalign(0.0);
    rec_auto_lbl.set_hexpand(true);
    let rec_auto = gtk4::Switch::new();
    rec_auto.set_active(profile.recording.record_while_streaming);
    rec_auto_row.append(&rec_auto_lbl);
    rec_auto_row.append(&rec_auto);
    rec_grid.attach(&rec_auto_row, 0, 10, 2, 1);
    let rec_auto_note = gtk4::Label::new(Some(
        "Start a Recording when a Stream starts. A Recording already active when the Stream starts is left untouched, and a failed start never stops the Stream.",
    ));
    rec_auto_note.set_xalign(0.0);
    rec_auto_note.set_hexpand(true);
    rec_auto_note.set_wrap(true);
    rec_auto_note.add_css_class("dim-label");
    rec_grid.attach(&rec_auto_note, 0, 11, 2, 1);
    let rec_keep_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rec_keep_lbl = gtk4::Label::new(Some("Keep recording after streaming stops"));
    rec_keep_lbl.set_xalign(0.0);
    rec_keep_lbl.set_hexpand(true);
    let rec_keep = gtk4::Switch::new();
    rec_keep.set_active(profile.recording.keep_recording_after_stream);
    rec_keep_row.append(&rec_keep_lbl);
    rec_keep_row.append(&rec_keep);
    rec_keep_row.set_sensitive(rec_auto.is_active());
    rec_grid.attach(&rec_keep_row, 0, 12, 2, 1);
    let rec_keep_note = gtk4::Label::new(Some(
        "When the automatically started Recording is active as the Stream stops, keep it running as a normal Recording instead of stopping it.",
    ));
    rec_keep_note.set_xalign(0.0);
    rec_keep_note.set_hexpand(true);
    rec_keep_note.set_wrap(true);
    rec_keep_note.add_css_class("dim-label");
    rec_keep_note.set_sensitive(rec_auto.is_active());
    rec_grid.attach(&rec_keep_note, 0, 13, 2, 1);
    {
        let rec_keep_row = rec_keep_row.clone();
        let rec_keep_note = rec_keep_note.clone();
        rec_auto.connect_active_notify(move |sw| {
            let active = sw.is_active();
            rec_keep_row.set_sensitive(active);
            rec_keep_note.set_sensitive(active);
        });
    }
    content.append(&rec_grid);
    let rec_encoder_controls = encoder_options_expander(
        &content,
        EncoderCodec::from_id(&profile.recording.codec),
        EncoderOutput::Recording,
        &profile.recording.encoder,
    );
    {
        let controls = rec_encoder_controls.clone();
        rec_codec.connect_selected_notify(move |dropdown| {
            let index = dropdown.selected() as usize % codec_ids.len();
            controls.codec_changed(
                EncoderCodec::from_id(codec_ids[index]),
                EncoderOutput::Recording,
            );
        });
    }

    // Streaming
    let stream_title = gtk4::Label::new(Some("Streaming (RTMP/RTMPS)"));
    stream_title.add_css_class("heading");
    stream_title.set_xalign(0.0);
    content.append(&stream_title);
    let st_grid = helper_grid();
    let url_entry = gtk4::Entry::new();
    url_entry.set_text(&profile.stream.url);
    url_entry.set_placeholder_text(Some("rtmp://server/app"));
    attach_row(&st_grid, 0, "Server URL", &url_entry);
    let key_entry = gtk4::Entry::new();
    key_entry.set_visibility(false);
    let key_stored = matches!(key_status, Ok(true));
    key_entry.set_placeholder_text(Some(if key_stored {
        "Leave empty to keep the stored key"
    } else {
        "Enter stream key"
    }));
    let key_status_text = match &key_status {
        Ok(true) => "Stored in the desktop keyring".to_string(),
        Ok(false) => "No stream key stored".to_string(),
        Err(e) => e.clone(),
    };
    let key_status_label = gtk4::Label::new(Some(&key_status_text));
    key_status_label.set_xalign(0.0);
    key_status_label.set_hexpand(true);
    key_status_label.set_wrap(true);
    key_status_label.add_css_class("dim-label");
    let key_remove_btn = gtk4::Button::with_label("Remove key");
    key_remove_btn.set_sensitive(key_stored);
    let key_status_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    key_status_row.append(&key_status_label);
    key_status_row.append(&key_remove_btn);
    let key_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    key_box.append(&key_entry);
    key_box.append(&key_status_row);
    attach_row(&st_grid, 1, "Stream key", &key_box);
    let key_remove_requested = Rc::new(Cell::new(false));
    {
        let key_entry = key_entry.clone();
        let key_status_label = key_status_label.clone();
        let key_remove_requested = key_remove_requested.clone();
        key_remove_btn.connect_clicked(move |btn| {
            key_entry.set_text("");
            key_remove_requested.set(true);
            key_status_label.set_text("Stored key will be removed when Apply is pressed");
            btn.set_sensitive(false);
        });
    }
    let st_codec = gtk4::DropDown::from_strings(&codec_names);
    let st_codec_idx = codec_ids
        .iter()
        .position(|c| *c == profile.stream.codec)
        .unwrap_or(0);
    st_codec.set_selected(st_codec_idx as u32);
    attach_row(&st_grid, 2, "Video codec", &st_codec);
    let st_br = spin_new(500.0, 60000.0, 100.0, 0);
    st_br.set_value(profile.stream.bitrate_kbps as f64);
    attach_row(&st_grid, 3, "Bitrate (kbps)", &st_br);
    let st_kf = spin_new(1.0, 10.0, 1.0, 0);
    st_kf.set_value(profile.stream.keyframe_seconds as f64);
    attach_row(&st_grid, 4, "Keyframe interval (s)", &st_kf);
    let st_ab = spin_new(32.0, 512.0, 8.0, 0);
    st_ab.set_value(profile.stream.audio_bitrate_kbps as f64);
    attach_row(&st_grid, 5, "Audio bitrate (kbps)", &st_ab);
    let st_adaptive_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let st_adaptive_lbl = gtk4::Label::new(Some("Adaptive bitrate"));
    st_adaptive_lbl.set_xalign(0.0);
    st_adaptive_lbl.set_hexpand(true);
    let st_adaptive = gtk4::Switch::new();
    st_adaptive.set_active(profile.stream.adaptive_bitrate);
    st_adaptive_row.append(&st_adaptive_lbl);
    st_adaptive_row.append(&st_adaptive);
    st_grid.attach(&st_adaptive_row, 0, 6, 2, 1);
    let st_adaptive_note = gtk4::Label::new(Some(
        "Lower video bitrate when upload congests and recover it after a stable period; each change restarts the encoder and reconnects at the next keyframe.",
    ));
    st_adaptive_note.set_xalign(0.0);
    st_adaptive_note.set_hexpand(true);
    st_adaptive_note.set_wrap(true);
    st_adaptive_note.add_css_class("dim-label");
    st_grid.attach(&st_adaptive_note, 0, 7, 2, 1);
    content.append(&st_grid);
    let st_encoder_controls = encoder_options_expander(
        &content,
        EncoderCodec::from_id(&profile.stream.codec),
        EncoderOutput::Streaming,
        &profile.stream.encoder,
    );
    {
        let controls = st_encoder_controls.clone();
        st_codec.connect_selected_notify(move |dropdown| {
            let index = dropdown.selected() as usize % codec_ids.len();
            controls.codec_changed(
                EncoderCodec::from_id(codec_ids[index]),
                EncoderOutput::Streaming,
            );
        });
    }

    // Preview (global)
    let preview_title = gtk4::Label::new(Some("Preview"));
    preview_title.add_css_class("heading");
    preview_title.set_xalign(0.0);
    content.append(&preview_title);
    let preview_grid = helper_grid();
    let preview = global.preview.clamped();
    let preview_enabled_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let preview_enabled_lbl = gtk4::Label::new(Some("Enable Canvas preview"));
    preview_enabled_lbl.set_xalign(0.0);
    preview_enabled_lbl.set_hexpand(true);
    let preview_enabled = gtk4::Switch::new();
    preview_enabled.set_active(preview.enabled);
    preview_enabled_row.append(&preview_enabled_lbl);
    preview_enabled_row.append(&preview_enabled);
    preview_grid.attach(&preview_enabled_row, 0, 0, 2, 1);
    let preview_w = spin_new(
        config::MIN_PREVIEW_WIDTH as f64,
        config::MAX_PREVIEW_WIDTH as f64,
        16.0,
        0,
    );
    preview_w.set_value(preview.max_width as f64);
    attach_row(&preview_grid, 1, "Max width (px)", &preview_w);
    let preview_h = spin_new(
        config::MIN_PREVIEW_HEIGHT as f64,
        config::MAX_PREVIEW_HEIGHT as f64,
        16.0,
        0,
    );
    preview_h.set_value(preview.max_height as f64);
    attach_row(&preview_grid, 2, "Max height (px)", &preview_h);
    let preview_max_fps = max_configurable_preview_fps(monitor_refresh_rate_mhz(&parent));
    let preview_fps = spin_new(1.0, preview_max_fps as f64, 1.0, 0);
    preview_fps.set_value(preview.fps.min(preview_max_fps) as f64);
    attach_row(&preview_grid, 3, "Max FPS", &preview_fps);
    let preview_note = gtk4::Label::new(Some(
        "Fits the Canvas preview into this box while preserving its aspect ratio (never larger than the Canvas). Max FPS caps the preview refresh rate and is limited by the monitor refresh rate. Applies to the Preview and Program panes; Outputs are not affected. When disabled, the panes show a placeholder and editing remains available.",
    ));
    preview_note.set_xalign(0.0);
    preview_note.set_hexpand(true);
    preview_note.set_wrap(true);
    preview_note.add_css_class("dim-label");
    preview_grid.attach(&preview_note, 0, 4, 2, 1);
    content.append(&preview_grid);

    // Snapping (global)
    let snap_title = gtk4::Label::new(Some("Snapping"));
    snap_title.add_css_class("heading");
    snap_title.set_xalign(0.0);
    content.append(&snap_title);
    let snap_grid = helper_grid();
    let snapping_cfg = global.snapping.clamped();
    let snap_enabled_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let snap_enabled_lbl = gtk4::Label::new(Some("Enable snapping"));
    snap_enabled_lbl.set_xalign(0.0);
    snap_enabled_lbl.set_hexpand(true);
    let snap_enabled = gtk4::Switch::new();
    snap_enabled.set_active(snapping_cfg.enabled);
    snap_enabled_row.append(&snap_enabled_lbl);
    snap_enabled_row.append(&snap_enabled);
    snap_grid.attach(&snap_enabled_row, 0, 0, 2, 1);
    let snap_canvas_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let snap_canvas_lbl = gtk4::Label::new(Some("Snap to Canvas edges and center"));
    snap_canvas_lbl.set_xalign(0.0);
    snap_canvas_lbl.set_hexpand(true);
    let snap_canvas = gtk4::Switch::new();
    snap_canvas.set_active(snapping_cfg.snap_to_canvas);
    snap_canvas_row.append(&snap_canvas_lbl);
    snap_canvas_row.append(&snap_canvas);
    snap_grid.attach(&snap_canvas_row, 0, 1, 2, 1);
    let snap_placements_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let snap_placements_lbl = gtk4::Label::new(Some("Snap to other placements"));
    snap_placements_lbl.set_xalign(0.0);
    snap_placements_lbl.set_hexpand(true);
    let snap_placements = gtk4::Switch::new();
    snap_placements.set_active(snapping_cfg.snap_to_placements);
    snap_placements_row.append(&snap_placements_lbl);
    snap_placements_row.append(&snap_placements);
    snap_grid.attach(&snap_placements_row, 0, 2, 2, 1);
    let snap_distance = spin_new(
        config::MIN_SNAP_DISTANCE as f64,
        config::MAX_SNAP_DISTANCE as f64,
        1.0,
        0,
    );
    snap_distance.set_value(snapping_cfg.distance_px as f64);
    attach_row(&snap_grid, 3, "Distance (screen px)", &snap_distance);
    let snap_note = gtk4::Label::new(Some(
        "Hold Ctrl while dragging on the canvas to invert snapping for that gesture.",
    ));
    snap_note.set_xalign(0.0);
    snap_note.set_hexpand(true);
    snap_note.set_wrap(true);
    snap_note.add_css_class("dim-label");
    snap_grid.attach(&snap_note, 0, 4, 2, 1);
    content.append(&snap_grid);

    // Global behavior
    let glob_title = gtk4::Label::new(Some("Window & Tray"));
    glob_title.add_css_class("heading");
    glob_title.set_xalign(0.0);
    content.append(&glob_title);
    let glob_grid = helper_grid();
    let close_dd =
        gtk4::DropDown::from_strings(&["Keep running in background", "Quit application"]);
    close_dd.set_selected(if global.on_window_close == WindowClose::Background {
        0
    } else {
        1
    });
    attach_row(&glob_grid, 0, "On window close", &close_dd);
    let always_tray_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let at_lbl = gtk4::Label::new(Some("Always show tray icon"));
    at_lbl.set_xalign(0.0);
    at_lbl.set_hexpand(true);
    let at_switch = gtk4::Switch::new();
    at_switch.set_active(global.tray.always);
    always_tray_row.append(&at_lbl);
    always_tray_row.append(&at_switch);
    glob_grid.attach(&always_tray_row, 0, 1, 2, 1);
    let headless_tray_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let ht_lbl = gtk4::Label::new(Some("Tray icon for headless instances"));
    ht_lbl.set_xalign(0.0);
    ht_lbl.set_hexpand(true);
    let ht_switch = gtk4::Switch::new();
    ht_switch.set_active(global.tray.headless);
    headless_tray_row.append(&ht_lbl);
    headless_tray_row.append(&ht_switch);
    glob_grid.attach(&headless_tray_row, 0, 2, 2, 1);
    let confirm_stream_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cs_lbl = gtk4::Label::new(Some("Confirm before starting streaming"));
    cs_lbl.set_xalign(0.0);
    cs_lbl.set_hexpand(true);
    let cs_switch = gtk4::Switch::new();
    cs_switch.set_active(global.confirm_stream_start);
    confirm_stream_row.append(&cs_lbl);
    confirm_stream_row.append(&cs_switch);
    glob_grid.attach(&confirm_stream_row, 0, 3, 2, 1);
    let confirm_stop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cstop_lbl = gtk4::Label::new(Some("Confirm before stopping streaming"));
    cstop_lbl.set_xalign(0.0);
    cstop_lbl.set_hexpand(true);
    let cstop_switch = gtk4::Switch::new();
    cstop_switch.set_active(global.confirm_stream_stop);
    confirm_stop_row.append(&cstop_lbl);
    confirm_stop_row.append(&cstop_switch);
    glob_grid.attach(&confirm_stop_row, 0, 4, 2, 1);
    content.append(&glob_grid);

    scroller.set_child(Some(&content));
    root_box.append(&scroller);
    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    footer.set_margin_top(8);
    footer.set_margin_bottom(10);
    footer.set_margin_start(14);
    footer.set_margin_end(14);
    let msg_label = gtk4::Label::new(None);
    msg_label.set_xalign(0.0);
    msg_label.set_hexpand(true);
    msg_label.add_css_class("dim-label");
    let cancel_btn = gtk4::Button::with_label("Close");
    let apply_btn = gtk4::Button::with_label("Apply");
    apply_btn.add_css_class("suggested-action");
    footer.append(&msg_label);
    footer.append(&cancel_btn);
    footer.append(&apply_btn);
    root_box.append(&footer);
    window.set_child(Some(&root_box));

    // Profile buttons
    {
        let app_rc = app_rc.clone();
        let window = window.clone();
        let prof_dropdown = prof_dropdown.clone();
        let profiles = profiles.clone();
        switch_btn.connect_clicked(move |_| {
            let idx = prof_dropdown.selected() as usize;
            if let Some(name) = profiles.get(idx) {
                let res = { app_rc.borrow_mut().switch_profile(name) };
                match res {
                    Ok(msg) => {
                        camerino_host::notify::notify("Camerino", &msg);
                        window.close();
                    }
                    Err(e) => {
                        camerino_host::notify::notify("Camerino error", &e);
                    }
                }
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let window = window.clone();
        new_btn.connect_clicked(move |_| {
            let app_rc2 = app_rc.clone();
            let window2 = window.clone();
            prompt_text(&app_rc, "New Profile", "new-profile", move |name| {
                let res = { app_rc2.borrow_mut().create_named_profile(&name) };
                match res {
                    Ok(_) => {
                        camerino_host::notify::notify(
                            "Camerino",
                            &format!("Profile '{name}' created"),
                        );
                        window2.close();
                        open_preferences(&app_rc2);
                    }
                    Err(e) => {
                        camerino_host::notify::notify("Camerino error", &e);
                    }
                }
            });
        });
    }
    {
        let app_rc = app_rc.clone();
        let window = window.clone();
        let profile_name = profile_name.clone();
        dup_btn.connect_clicked(move |_| {
            let app_rc2 = app_rc.clone();
            let window2 = window.clone();
            let source_name = profile_name.clone();
            prompt_text(
                &app_rc,
                "Duplicate Profile",
                "copy-of-profile",
                move |name| {
                    let res = {
                        app_rc2
                            .borrow_mut()
                            .duplicate_named_profile(&source_name, &name)
                    };
                    match res {
                        Ok(_) => {
                            camerino_host::notify::notify(
                                "Camerino",
                                &format!("Profile '{name}' created"),
                            );
                            window2.close();
                            open_preferences(&app_rc2);
                        }
                        Err(e) => {
                            camerino_host::notify::notify("Camerino error", &e);
                        }
                    }
                },
            );
        });
    }
    {
        let app_rc = app_rc.clone();
        let window = window.clone();
        let profile_name = profile_name.clone();
        rename_btn.connect_clicked(move |_| {
            let app_rc2 = app_rc.clone();
            let window2 = window.clone();
            let old = profile_name.clone();
            let initial = old.clone();
            prompt_text(&app_rc, "Rename Profile", &initial, move |name| {
                let res = { app_rc2.borrow_mut().rename_named_profile(&old, &name) };
                match res {
                    Ok(_) => {
                        camerino_host::notify::notify(
                            "Camerino",
                            &format!("Profile renamed to '{name}'"),
                        );
                        window2.close();
                        open_preferences(&app_rc2);
                    }
                    Err(e) => {
                        camerino_host::notify::notify("Camerino error", &e);
                    }
                }
            });
        });
    }
    {
        let app_rc = app_rc.clone();
        let window = window.clone();
        let profiles = profiles.clone();
        delete_btn.connect_clicked(move |_| {
            let idx = prof_dropdown.selected() as usize;
            if let Some(name) = profiles.get(idx) {
                let res = { app_rc.borrow_mut().delete_named_profile(name) };
                match res {
                    Ok(_) => {
                        camerino_host::notify::notify(
                            "Camerino",
                            &format!("Profile '{name}' deleted"),
                        );
                        window.close();
                        open_preferences(&app_rc);
                    }
                    Err(e) => {
                        camerino_host::notify::notify("Camerino error", &e);
                    }
                }
            }
        });
    }
    {
        let window = window.clone();
        cancel_btn.connect_clicked(move |_| window.close());
    }
    {
        let app_rc = app_rc.clone();
        let window = window.clone();
        let msg_label = msg_label.clone();
        let key_entry = key_entry.clone();
        let key_remove_requested = key_remove_requested.clone();
        let cs_switch = cs_switch.clone();
        let cstop_switch = cstop_switch.clone();
        let preview_enabled = preview_enabled.clone();
        let snap_enabled = snap_enabled.clone();
        let snap_canvas = snap_canvas.clone();
        let snap_placements = snap_placements.clone();
        let snap_distance = snap_distance.clone();
        let rec_encoder_controls = rec_encoder_controls.clone();
        let st_encoder_controls = st_encoder_controls.clone();
        let out_color_space = out_color_space.clone();
        let out_color_range = out_color_range.clone();
        apply_btn.connect_clicked(move |_| {
            let active = outputs_active(&app_rc);
            let new_canvas = config::CanvasConfig {
                width: cw.value().round().max(0.0) as u32,
                height: ch.value().round().max(0.0) as u32,
                fps: cfps.value().round().max(0.0) as u32,
            }
            .normalized();
            let mut app = app_rc.borrow_mut();
            if active && new_canvas != app.profile.canvas {
                msg_label.set_text("Canvas settings cannot change while recording or streaming.");
                return;
            }
            cw.set_value(new_canvas.width as f64);
            ch.set_value(new_canvas.height as f64);
            cfps.set_value(new_canvas.fps as f64);
            let new_stream_key = key_entry.text().trim().to_string();
            let remove_stream_key = key_remove_requested.get() && new_stream_key.is_empty();
            if !new_stream_key.is_empty() {
                if let Err(e) = secrets::set_stream_key(&app.profile_name, &new_stream_key) {
                    msg_label.set_text(&format!("Failed to save stream key: {e}"));
                    return;
                }
                app.profile.stream.legacy_key.clear();
            } else if remove_stream_key {
                if let Err(e) = secrets::delete_stream_key(&app.profile_name) {
                    msg_label.set_text(&format!("Failed to remove stream key: {e}"));
                    return;
                }
                app.profile.stream.legacy_key.clear();
            }
            app.profile.canvas = new_canvas;
            let color_space_idx = out_color_space.selected() as usize % ColorSpace::options().len();
            app.profile.color_space = ColorSpace::options()[color_space_idx];
            let color_range_idx = out_color_range.selected() as usize % ColorRange::options().len();
            app.profile.color_range = ColorRange::options()[color_range_idx];
            app.profile.recording.directory = dir_entry.text().to_string();
            app.profile.recording.filename_pattern = pattern_entry.text().to_string();
            app.profile.recording.codec =
                codec_ids[rec_codec.selected() as usize % codec_ids.len()].to_string();
            app.profile.recording.encoder = rec_encoder_controls.current_config();
            app.profile.recording.cq = rec_cq.value() as u32;
            app.profile.recording.audio_bitrate_kbps = rec_ab.value() as u32;
            app.profile.recording.separate_audio_tracks = rec_tracks.is_active();
            app.profile.recording.use_stream_encoder = rec_stream.is_active();
            app.profile.recording.split_on_stream_bitrate_change = rec_split.is_active();
            app.profile.recording.record_while_streaming = rec_auto.is_active();
            app.profile.recording.keep_recording_after_stream = rec_keep.is_active();
            app.profile.stream.url = url_entry.text().to_string();
            app.profile.stream.codec =
                codec_ids[st_codec.selected() as usize % codec_ids.len()].to_string();
            app.profile.stream.encoder = st_encoder_controls.current_config();
            app.profile.stream.bitrate_kbps = st_br.value() as u32;
            app.profile.stream.keyframe_seconds = st_kf.value() as u32;
            app.profile.stream.audio_bitrate_kbps = st_ab.value() as u32;
            app.profile.stream.adaptive_bitrate = st_adaptive.is_active();
            app.global.on_window_close = if close_dd.selected() == 0 {
                WindowClose::Background
            } else {
                WindowClose::Quit
            };
            app.global.tray.always = at_switch.is_active();
            app.global.tray.headless = ht_switch.is_active();
            app.global.confirm_stream_start = cs_switch.is_active();
            app.global.confirm_stream_stop = cstop_switch.is_active();
            let preview_cfg = config::PreviewConfig {
                enabled: preview_enabled.is_active(),
                max_width: preview_w.value() as u32,
                max_height: preview_h.value() as u32,
                fps: preview_fps.value().round() as u32,
            }
            .clamped();
            app.global.preview = preview_cfg.clone();
            app.engine.set_preview_config(&preview_cfg);
            app.global.snapping = config::SnappingConfig {
                enabled: snap_enabled.is_active(),
                snap_to_canvas: snap_canvas.is_active(),
                snap_to_placements: snap_placements.is_active(),
                distance_px: snap_distance.value().round().max(1.0) as u32,
            }
            .clamped();
            let global_copy: GlobalConfig = app.global.clone();
            app.commit_profile_raw();
            if let Err(e) = config::save_global(&global_copy) {
                msg_label.set_text(&format!("Failed to save global config: {e}"));
            } else {
                camerino_host::notify::notify("Camerino", "Preferences saved");
                window.close();
            }
        });
    }
    window.present();
}

fn populate_source_popover(
    popover: &gtk4::Popover,
    app_rc: &Rc<RefCell<App>>,
    overlay: &adw::ToastOverlay,
) {
    let source_pop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    source_pop_box.set_margin_top(6);
    source_pop_box.set_margin_bottom(6);
    source_pop_box.set_margin_start(6);
    source_pop_box.set_margin_end(6);
    for (idx, name) in [
        "Monitor",
        "Window",
        "Camera",
        "Image",
        "Text",
        "Solid Color",
        "Media",
        "Browser",
        "Microphone / Aux",
        "System Audio",
    ]
    .iter()
    .enumerate()
    {
        let btn = gtk4::Button::with_label(name);
        btn.add_css_class("flat");
        let app_rc = app_rc.clone();
        let overlay = overlay.clone();
        let popover = popover.clone();
        btn.connect_clicked(move |_| {
            let res = add_source_by_index(&app_rc, idx);
            if let Err(e) = res {
                toast(&overlay, &e);
            }
            popover.popdown();
        });
        source_pop_box.append(&btn);
    }

    let existing: Vec<(String, String)> = {
        let app = app_rc.borrow();
        let scene_id = app.editor_scene_id();
        app.profile
            .sources
            .iter()
            .filter(|s| !app.profile.scene_has_source(&scene_id, &s.id))
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect()
    };
    source_pop_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let existing_title = gtk4::Label::new(Some("Existing sources"));
    existing_title.set_xalign(0.0);
    existing_title.add_css_class("dim-label");
    existing_title.add_css_class("caption");
    existing_title.set_margin_top(6);
    existing_title.set_margin_start(6);
    source_pop_box.append(&existing_title);
    if existing.is_empty() {
        let empty = gtk4::Label::new(Some("No other sources in this profile"));
        empty.set_xalign(0.0);
        empty.add_css_class("dim-label");
        empty.set_margin_top(4);
        empty.set_margin_bottom(4);
        empty.set_margin_start(6);
        source_pop_box.append(&empty);
    } else {
        for (id, name) in existing {
            let btn = gtk4::Button::with_label(&name);
            btn.add_css_class("flat");
            let app_rc = app_rc.clone();
            let overlay = overlay.clone();
            let popover = popover.clone();
            btn.connect_clicked(move |_| {
                let res = app_rc
                    .borrow_mut()
                    .add_existing_source_to_preview_scene(&id);
                if let Err(e) = res {
                    toast(&overlay, &e);
                }
                popover.popdown();
            });
            source_pop_box.append(&btn);
        }
    }
    popover.set_child(Some(&source_pop_box));
}

pub fn build_ui(app_rc: &Rc<RefCell<App>>) -> Ui {
    let (
        initial_studio,
        profile_name,
        initial_preview_enabled,
        initial_canvas_fps,
        initial_canvas_width,
        initial_canvas_height,
    ) = {
        let app = app_rc.borrow();
        (
            app.profile.studio_mode,
            app.profile_name.clone(),
            app.global.preview.enabled,
            app.profile.canvas.fps.max(1) as f64,
            app.profile.canvas.width.max(1),
            app.profile.canvas.height.max(1),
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
             .source-row-button { min-height: 0; min-width: 0; padding: 4px; }",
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

    // Main layout
    let main_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    main_box.set_vexpand(true);

    // Left panel
    let left = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    left.set_size_request(230, -1);
    left.set_margin_top(6);
    left.set_margin_bottom(6);
    left.set_margin_start(6);
    left.set_margin_end(6);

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
    scenes_header.append(&scenes_title);
    scenes_header.append(&add_scene_btn);
    scenes_header.append(&duplicate_scene_btn);
    scenes_header.append(&rename_scene_btn);
    scenes_header.append(&remove_scene_btn);
    left.append(&scenes_header);

    let scenes_list = gtk4::ListBox::new();
    scenes_list.set_selection_mode(gtk4::SelectionMode::Single);
    let scenes_scroll = gtk4::ScrolledWindow::new();
    scenes_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    scenes_scroll.set_min_content_height(130);
    scenes_scroll.set_max_content_height(190);
    scenes_scroll.set_propagate_natural_height(true);
    scenes_scroll.set_child(Some(&scenes_list));
    left.append(&scenes_scroll);

    let sources_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let sources_title = gtk4::Label::new(Some("Sources"));
    sources_title.add_css_class("heading");
    sources_title.set_xalign(0.0);
    sources_title.set_hexpand(true);
    let add_source_btn = gtk4::MenuButton::new();
    add_source_btn.set_icon_name("list-add-symbolic");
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
    left.append(&sources_header);

    // Add source popover (rebuilt on open so the existing-sources list is current)
    let source_popover = gtk4::Popover::new();
    populate_source_popover(&source_popover, app_rc, &toast_overlay);
    {
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        source_popover.connect_show(move |popover| {
            populate_source_popover(popover, &app_rc, &overlay);
        });
    }
    add_source_btn.set_popover(Some(&source_popover));

    let sources_list = gtk4::ListBox::new();
    sources_list.set_selection_mode(gtk4::SelectionMode::Single);
    let sources_scroll = gtk4::ScrolledWindow::new();
    sources_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    sources_scroll.set_vexpand(true);
    sources_scroll.set_child(Some(&sources_list));
    left.append(&sources_scroll);
    main_box.append(&left);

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
    let preview_offload = gtk4::GraphicsOffload::new(Some(&preview_picture));
    let preview_rect = Rc::new(Cell::new(PreviewRect::default()));
    let preview_snapped = SnappedPreview::new();
    preview_snapped.set_aspect(initial_canvas_width, initial_canvas_height);
    preview_snapped.set_rect_sink(preview_rect.clone());
    preview_snapped.set_child(&preview_offload);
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
    let program_offload = gtk4::GraphicsOffload::new(Some(&program_picture));
    let program_snapped = SnappedPreview::new();
    program_snapped.set_aspect(initial_canvas_width, initial_canvas_height);
    program_snapped.set_child(&program_offload);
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

    // Mixer panel
    let mixer_panel = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    mixer_panel.set_margin_top(4);
    mixer_panel.set_margin_bottom(6);
    mixer_panel.set_margin_start(6);
    mixer_panel.set_margin_end(6);
    let mixer_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let mixer_title = gtk4::Label::new(Some("Audio Mixer"));
    mixer_title.add_css_class("heading");
    mixer_title.set_xalign(0.0);
    mixer_title.set_hexpand(true);
    let add_channel_btn = gtk4::MenuButton::new();
    add_channel_btn.set_label("Add Channel");
    let channel_popover = gtk4::Popover::new();
    let channel_pop_scroll = gtk4::ScrolledWindow::new();
    channel_pop_scroll.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    channel_pop_scroll.set_max_content_height(320);
    channel_pop_scroll.set_propagate_natural_height(true);
    let channel_pop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    channel_pop_box.set_margin_top(6);
    channel_pop_box.set_margin_bottom(6);
    channel_pop_box.set_margin_start(6);
    channel_pop_box.set_margin_end(6);
    {
        let add_browser = gtk4::Button::with_label("Browser audio");
        add_browser.add_css_class("flat");
        let app_rc = app_rc.clone();
        let overlay = toast_overlay.clone();
        add_browser.connect_clicked(move |_| {
            let res = {
                let mut app = app_rc.borrow_mut();
                app.add_audio_channel(AudioChannelKind::Browser, "Browser".to_string(), None)
            };
            if res.is_none() {
                toast(&overlay, "Could not add browser audio channel");
            }
        });
        channel_pop_box.append(&add_browser);
    }
    channel_pop_scroll.set_child(Some(&channel_pop_box));
    channel_popover.set_child(Some(&channel_pop_scroll));
    add_channel_btn.set_popover(Some(&channel_popover));
    mixer_header.append(&mixer_title);
    mixer_header.append(&add_channel_btn);
    mixer_panel.append(&mixer_header);
    let mixer_scroll = gtk4::ScrolledWindow::new();
    mixer_scroll.set_policy(gtk4::PolicyType::Automatic, gtk4::PolicyType::Never);
    mixer_scroll.set_min_content_height(150);
    mixer_scroll.set_max_content_height(170);
    mixer_scroll.set_propagate_natural_height(true);
    let mixer_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    mixer_box.set_margin_top(4);
    mixer_box.set_margin_bottom(4);
    mixer_box.set_margin_start(4);
    mixer_box.set_margin_end(4);
    mixer_scroll.set_child(Some(&mixer_box));
    mixer_panel.append(&mixer_scroll);

    let content_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    content_box.append(&main_box);
    content_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    content_box.append(&mixer_panel);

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
    let left_widgets = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    left_widgets.set_hexpand(true);
    left_widgets.append(&primary_status_slot);
    left_widgets.append(&status_streaming.root);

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
    let metric_cpu = StatusIndicator::new("applications-system-symbolic", None, true);
    metric_cpu.fix_label_width(&["CPU 100.0%", "CPU —"]);
    metric_cpu.set_text("CPU —");
    let metric_ram = StatusIndicator::new("drive-harddisk-symbolic", None, true);
    metric_ram.fix_label_width(&["RAM 99999 MB", "RAM —"]);
    metric_ram.set_text("RAM —");
    let right_widgets = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    right_widgets.append(&metric_fps.root);
    right_widgets.append(&metric_gpu.root);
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
        primary_status_slot,
        metric_fps,
        metric_gpu,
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
        inspector_box: inspector_box.clone(),
        mixer_box: mixer_box.clone(),
        mixer_vus: Rc::new(RefCell::new(HashMap::new())),
        toast_overlay: toast_overlay.clone(),
        syncing_lists: Rc::new(Cell::new(false)),
        syncing_toggle: Rc::new(Cell::new(false)),
        syncing_preview_toggle: Rc::new(Cell::new(false)),
        syncing_transition: Rc::new(Cell::new(false)),
        transition_tick_active: Rc::new(Cell::new(false)),
        drag_state: Rc::new(RefCell::new(DragState::default())),
        inspector_status: Rc::new(RefCell::new(None)),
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
        monitor_refresh_mhz: 0,
        dmabuf_disabled: std::env::var("GSK_RENDERER")
            .map(|r| r.eq_ignore_ascii_case("cairo"))
            .unwrap_or(false),
        dmabuf_warned: std::env::var("GSK_RENDERER")
            .map(|r| r.eq_ignore_ascii_case("cairo"))
            .unwrap_or(false),
        last_meter_tick: Instant::now() - Duration::from_secs(1),
        last_slow_tick: Instant::now() - Duration::from_secs(1),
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
            if app.engine.transition_active() {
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
            let _ = App::handle_request(&app_rc, camerino_host::ipc::Request::Quit);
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
                    let _ = App::handle_request(&app_rc, camerino_host::ipc::Request::Quit);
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
            let res = {
                let mut app = app_rc.borrow_mut();
                let id = app.editor_scene_id();
                app.remove_scene(&id)
            };
            if let Err(e) = res {
                toast(&overlay, &e);
            }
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
        remove_source_btn.connect_clicked(move |_| {
            let mut app = app_rc.borrow_mut();
            if let Some(id) = app.selected_source_id.clone() {
                app.remove_source(&id);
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
        cut_button.connect_clicked(move |_| {
            let mut app = app_rc.borrow_mut();
            app.history.break_coalesce();
            app.engine.cut_to_preview();
            app.profile_rev = app.profile_rev.wrapping_add(1);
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
            let guides = drag.borrow().guides;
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
            let x = off_x + rect.x as f64 * scale;
            let y = off_y + rect.y as f64 * scale;
            let sw = rect.w as f64 * scale;
            let sh = rect.h as f64 * scale;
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
            cr.rectangle(x, y, sw, sh);
            let _ = cr.stroke();
            if !src.locked {
                cr.set_source_rgba(0.25, 0.65, 0.98, 1.0);
                cr.rectangle(x + sw - 5.0, y + sh - 5.0, 10.0, 10.0);
                let _ = cr.fill();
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
        gesture.connect_pressed(move |_, _n, px, py| {
            {
                let app = app_rc_pressed.borrow();
                if !app.global.preview.enabled || app.engine.transition_active() {
                    return;
                }
            }
            let (source_hit, selected_before, transform) = {
                let mut app = app_rc_pressed.borrow_mut();
                let editor_scene = app.editor_scene_id();
                let cw = app.profile.canvas.width as f64;
                let ch = app.profile.canvas.height as f64;
                let Some((scale, off_x, off_y)) =
                    preview_snap::view_transform(preview_rect_pressed.get(), cw, ch)
                else {
                    return;
                };
                let cx = (px - off_x) / scale;
                let cy = (py - off_y) / scale;
                let mut hit: Option<(String, f32, f32, f32, f32)> = None;
                let audio_ids: HashSet<String> = app
                    .profile
                    .sources
                    .iter()
                    .filter(|source| source.kind.is_audio())
                    .map(|source| source.id.clone())
                    .collect();
                if let Some(scene) = app.profile.scene(&editor_scene) {
                    for p in scene.placements.iter().rev() {
                        if !p.visible || p.locked || audio_ids.contains(&p.source_id) {
                            continue;
                        }
                        let rect = bounds::placement_box(p);
                        if cx >= rect.x as f64
                            && cx <= (rect.x + rect.w) as f64
                            && cy >= rect.y as f64
                            && cy <= (rect.y + rect.h) as f64
                        {
                            hit = Some((p.source_id.clone(), rect.x, rect.y, rect.w, rect.h));
                            break;
                        }
                    }
                }
                let selected_before = app.selected_source_id.clone();
                if let Some((id, _, _, _, _)) = &hit {
                    if app.selected_source_id.as_deref() != Some(id.as_str()) {
                        app.history.break_coalesce();
                    }
                    app.selected_source_id = Some(id.clone());
                }
                (hit, selected_before, (scale, off_x, off_y))
            };
            let _ = selected_before;
            if let Some((id, sx, sy, sw, sh)) = source_hit {
                let (scale, off_x, off_y) = transform;
                let cx = (px - off_x) / scale;
                let cy = (py - off_y) / scale;
                let near_handle = (cx as f32 - (sx + sw)).abs() <= 24.0 / scale as f32
                    && (cy as f32 - (sy + sh)).abs() <= 24.0 / scale as f32;
                let mut d = drag_pressed.borrow_mut();
                d.active = true;
                d.dragging = false;
                d.mode = if near_handle {
                    DragMode::Resize
                } else {
                    DragMode::Move
                };
                d.source_id = Some(id);
                d.start_widget = (px, py);
                d.start_canvas = (cx as f32, cy as f32);
                d.orig = (sx, sy, sw, sh);
                d.last_canvas = d.start_canvas;
                d.last_ctrl = ctrl_held();
                d.guides = camerino_model::snapping::SnapGuides::default();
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
        motion.connect_motion(move |_, px, py| {
            {
                let app = app_rc.borrow();
                if !app.global.preview.enabled || app.engine.transition_active() {
                    return;
                }
            }
            let (active, dragging, start_widget) = {
                let d = drag.borrow();
                (d.active, d.dragging, d.start_widget)
            };
            if !active {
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
                let app = app_rc.borrow();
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
            apply_drag_at(&app_rc, &drag, &area, cx, cy, ctrl_held());
            area.queue_draw();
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
            let (was_active, was_dragging, mode) = {
                let mut d = drag.borrow_mut();
                let active = d.active;
                let dragging = d.dragging;
                let mode = d.mode;
                d.active = false;
                d.dragging = false;
                d.mode = DragMode::None;
                d.source_id = None;
                d.guides = camerino_model::snapping::SnapGuides::default();
                (active, dragging, mode)
            };
            if was_active && was_dragging {
                let label = match mode {
                    DragMode::Resize => "Resize Source",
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
            let refresh = {
                let d = drag.borrow();
                d.active && d.dragging && d.last_ctrl != ctrl
            };
            if refresh {
                let (cx, cy) = {
                    let d = drag.borrow();
                    d.last_canvas
                };
                apply_drag_at(&app_rc, &drag, &area, cx, cy, ctrl);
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
                url: String::new(),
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

fn monitor_refresh_rate_mhz(window: &impl IsA<gtk4::Window>) -> i32 {
    let window = window.upcast_ref::<gtk4::Window>();
    let display = gtk4::prelude::WidgetExt::display(window);
    window
        .native()
        .and_then(|native| native.surface())
        .and_then(|surface| display.monitor_at_surface(&surface))
        .map(|monitor| monitor.refresh_rate())
        .unwrap_or(0)
}

fn max_configurable_preview_fps(monitor_refresh_mhz: i32) -> u32 {
    if monitor_refresh_mhz > 0 {
        ((monitor_refresh_mhz as f64) / 1000.0).ceil().max(1.0) as u32
    } else {
        60
    }
}

pub fn preview_period(configured_fps: u32, monitor_refresh_mhz: i32) -> Duration {
    let configured = configured_fps.max(1) as f64;
    let refresh_hz = if monitor_refresh_mhz > 0 {
        monitor_refresh_mhz as f64 / 1000.0
    } else {
        60.0
    };
    let effective = configured.min(refresh_hz).max(1.0);
    Duration::from_secs_f64(1.0 / effective)
}

pub fn preview_frame_interval(app_rc: &Rc<RefCell<App>>) -> Duration {
    let fps = app_rc.borrow().global.preview.clamped().fps;
    preview_period(fps, ui_monitor_refresh_mhz())
}

/// While a Transition is active, drives `tick_preview()` from GTK's frame
/// clock (one presentation per compositor frame) instead of the normal
/// low-rate preview timer. Returns true when the frame-clock driver owns
/// preview presentation in this main-loop iteration.
pub fn sync_transition_preview_driver(app_rc: &Rc<RefCell<App>>) -> bool {
    let Some((window, flag)) = UI.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|ui| (ui.window.clone(), ui.transition_tick_active.clone()))
    }) else {
        return false;
    };
    let active = app_rc.borrow().engine.transition_active();
    if !active {
        return false;
    }
    if !flag.get() {
        flag.set(true);
        let app_rc_tick = app_rc.clone();
        let flag_tick = flag.clone();
        window.add_tick_callback(move |_widget, _frame_clock| {
            let active = app_rc_tick.borrow().engine.transition_active();
            if active {
                tick_preview(&app_rc_tick);
                glib::ControlFlow::Continue
            } else {
                flag_tick.set(false);
                tick_preview(&app_rc_tick);
                glib::ControlFlow::Break
            }
        });
    }
    true
}

struct DmabufRelease {
    fd: i32,
    released: Arc<AtomicBool>,
    closed: AtomicBool,
}

impl DmabufRelease {
    fn release(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) && self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
        }
        self.released.store(true, Ordering::Release);
    }
}

fn present_dmabuf_picture(
    display: &gtk4::gdk::Display,
    formats: &gtk4::gdk::DmabufFormats,
    picture: &gtk4::Picture,
    export: ExportedPreview,
) -> Result<(), ()> {
    if !formats.contains(export.fourcc(), export.modifier()) {
        return Err(());
    }
    let parts = export.into_parts();
    let release = Arc::new(DmabufRelease {
        fd: parts.fd,
        released: parts.released,
        closed: AtomicBool::new(false),
    });
    let builder = gtk4::gdk::DmabufTextureBuilder::new()
        .set_display(display)
        .set_width(parts.info.width)
        .set_height(parts.info.height)
        .set_fourcc(parts.info.fourcc)
        .set_modifier(parts.info.modifier)
        .set_n_planes(1)
        .set_offset(0, parts.info.offset)
        .set_stride(0, parts.info.stride)
        .set_premultiplied(false);
    // SAFETY: the builder does not own the fd; `release` closes it and frees
    // the ring slot when GTK drops the texture, and is idempotent on failure.
    let builder = unsafe { builder.set_fd(0, parts.fd) };
    let release_for_texture = release.clone();
    let texture = unsafe { builder.build_with_release_func(move || release_for_texture.release()) };
    match texture {
        Ok(texture) => {
            picture.set_paintable(Some(&texture));
            Ok(())
        }
        Err(_) => {
            release.release();
            Err(())
        }
    }
}

fn set_memory_picture(picture: &gtk4::Picture, data: Vec<u8>, w: u32, h: u32) {
    let bytes = glib::Bytes::from_owned(data);
    let tex = gtk4::gdk::MemoryTexture::new(
        w as i32,
        h as i32,
        gtk4::gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        (w * 4) as usize,
    );
    picture.set_paintable(Some(&tex));
}

pub fn tick_preview(app_rc: &Rc<RefCell<App>>) {
    let ui_opt = take_ui();
    let Some(mut ui) = ui_opt else {
        return;
    };
    let (visible, enabled, studio) = {
        let app = app_rc.borrow();
        (
            app.window_visible,
            app.global.preview.enabled,
            app.profile.studio_mode,
        )
    };
    if !visible || !enabled {
        put_ui(ui);
        return;
    }
    let changed = {
        let mut app = app_rc.borrow_mut();
        app.engine.render_previews(studio)
    };
    if !changed {
        put_ui(ui);
        return;
    }

    let display = gtk4::prelude::WidgetExt::display(&ui.window);
    let formats = display.dmabuf_formats();
    let mut dmabuf_failed = false;
    let mut fallback_preview = ui.dmabuf_disabled;
    let mut fallback_program = ui.dmabuf_disabled && studio;

    if !ui.dmabuf_disabled {
        let mut app = app_rc.borrow_mut();
        match app.engine.export_preview_dmabuf() {
            Ok(export) => {
                if present_dmabuf_picture(&display, &formats, &ui.preview_picture, export).is_err()
                {
                    dmabuf_failed = true;
                    fallback_preview = true;
                }
            }
            Err(PreviewExportError::Busy) => fallback_preview = true,
            Err(PreviewExportError::Unavailable) => {
                dmabuf_failed = true;
                fallback_preview = true;
            }
        }
        if studio {
            match app.engine.export_program_preview_dmabuf() {
                Ok(export) => {
                    if present_dmabuf_picture(&display, &formats, &ui.program_picture, export)
                        .is_err()
                    {
                        dmabuf_failed = true;
                        fallback_program = true;
                    }
                }
                Err(PreviewExportError::Busy) => fallback_program = true,
                Err(PreviewExportError::Unavailable) => {
                    dmabuf_failed = true;
                    fallback_program = true;
                }
            }
        }
    }
    if dmabuf_failed {
        ui.dmabuf_disabled = true;
        if !ui.dmabuf_warned {
            ui.dmabuf_warned = true;
            eprintln!(
                "camerino: DMA-BUF preview presentation unavailable; falling back to CPU readback"
            );
        }
    }
    if fallback_preview || fallback_program {
        let mut app = app_rc.borrow_mut();
        if fallback_preview {
            if let Some((data, w, h)) = app.engine.read_preview() {
                set_memory_picture(&ui.preview_picture, data, w, h);
            }
        }
        if fallback_program {
            if let Some((data, w, h)) = app.engine.read_program_preview() {
                set_memory_picture(&ui.program_picture, data, w, h);
            }
        }
    }
    put_ui(ui);
}

pub fn tick_ui(app_rc: &Rc<RefCell<App>>, now: Instant) {
    let ui_opt = take_ui();
    let Some(mut ui) = ui_opt else {
        return;
    };

    let (
        rev,
        preview_id,
        program_id,
        studio,
        transition_active,
        selected_source,
        selected_channel,
        preview_enabled,
        profile_snapshot,
    ) = {
        let app = app_rc.borrow();
        (
            app.profile_rev,
            app.engine.preview_scene_id.clone(),
            app.engine.program_scene_id.clone(),
            app.profile.studio_mode,
            app.engine.transition_active(),
            app.selected_source_id.clone(),
            app.selected_audio_channel.clone(),
            app.global.preview.enabled,
            app.profile.clone(),
        )
    };
    ui.preview_snapped.set_aspect(
        profile_snapshot.canvas.width,
        profile_snapshot.canvas.height,
    );
    ui.program_snapped.set_aspect(
        profile_snapshot.canvas.width,
        profile_snapshot.canvas.height,
    );
    let editor_scene_id = preview_id.clone();
    let editor_sources: Vec<String> = profile_snapshot
        .scene(&editor_scene_id)
        .map(|s| s.placements.iter().map(|p| p.source_id.clone()).collect())
        .unwrap_or_default();

    let rev_changed = rev != ui.last_rev;
    let need_lists = rev_changed
        || preview_id != ui.last_preview_scene
        || program_id != ui.last_program_scene
        || editor_scene_id != ui.last_editor_scene
        || editor_sources != ui.last_editor_scene_sources
        || studio != ui.last_studio
        || selected_source != ui.last_selected_source;
    if need_lists {
        // If editor scene changed and selected source is not part of it, clear selection.
        if editor_scene_id != ui.last_editor_scene {
            let clear_selection = {
                let app = app_rc.borrow();
                app.selected_source_id
                    .as_ref()
                    .is_some_and(|sel| !editor_sources.contains(sel))
            };
            if clear_selection {
                app_rc.borrow_mut().selected_source_id = None;
            }
        }
        rebuild_lists(&ui, app_rc);
        let selected_now = app_rc.borrow().selected_source_id.clone();
        rebuild_inspector(&ui, app_rc);
        ui.last_selected_source = selected_now;
        ui.last_rev = rev;
        ui.last_preview_scene = preview_id.clone();
        ui.last_program_scene = program_id.clone();
        ui.last_editor_scene = editor_scene_id.clone();
        ui.last_editor_scene_sources = editor_sources.clone();
        ui.last_studio = studio;
        ui.editor_overlay.queue_draw();
    }
    let mixer_signature: Vec<(String, bool, String)> = {
        let app = app_rc.borrow();
        app.profile
            .audio_channels
            .iter()
            .map(|ch| {
                let active = app.engine.audio.channel_active_in_program(&ch.id);
                let status = if matches!(
                    ch.kind,
                    AudioChannelKind::AudioInput | AudioChannelKind::AudioOutput
                ) {
                    app.engine
                        .audio
                        .device_status(&ch.id)
                        .unwrap_or_else(|| "Device unavailable".to_string())
                } else {
                    String::new()
                };
                (ch.id.clone(), active, status)
            })
            .collect()
    };
    if rev_changed
        || ui.last_selected_channel != selected_channel
        || mixer_signature != ui.last_mixer_signature
    {
        rebuild_mixer(&ui, app_rc);
        ui.last_selected_channel = selected_channel;
        ui.last_mixer_signature = mixer_signature;
    }

    // Studio mode + pane visibility
    if !ui.syncing_toggle.get() && ui.studio_toggle.is_active() != studio {
        ui.syncing_toggle.set(true);
        ui.studio_toggle.set_active(studio);
        ui.syncing_toggle.set(false);
    }
    ui.program_pane.set_visible(studio);
    ui.cut_button.set_visible(studio);
    ui.transition_button.set_visible(studio);
    ui.studio_toggle.set_sensitive(!transition_active);
    if transition_active != ui.last_transition_active {
        ui.last_transition_active = transition_active;
        ui.editor_overlay.queue_draw();
    }
    let studio_tip = if transition_active {
        "Studio Mode is locked during a transition"
    } else {
        "Toggle Preview/Program studio mode"
    };
    if ui.studio_toggle.tooltip_text().as_deref() != Some(studio_tip) {
        ui.studio_toggle.set_tooltip_text(Some(studio_tip));
    }
    if transition_active {
        let mut d = ui.drag_state.borrow_mut();
        if d.active || d.dragging || d.mode != DragMode::None {
            d.active = false;
            d.dragging = false;
            d.mode = DragMode::None;
            d.source_id = None;
            d.guides = camerino_model::snapping::SnapGuides::default();
        }
    }
    if preview_enabled != ui.last_preview_enabled {
        ui.last_preview_enabled = preview_enabled;
        apply_preview_enabled_ui(&ui, preview_enabled);
        ui.syncing_preview_toggle.set(true);
        update_preview_toggle(&ui.preview_toggle, preview_enabled);
        ui.syncing_preview_toggle.set(false);
        ui.editor_overlay.queue_draw();
    }

    // Undo/Redo header buttons
    {
        let app = app_rc.borrow();
        let can_undo = app.history.can_undo();
        ui.undo_button.set_sensitive(can_undo);
        let undo_tip = app
            .history
            .undo_label()
            .map(|label| format!("Undo {label}"))
            .unwrap_or_else(|| "Nothing to undo".to_string());
        if ui.undo_button.tooltip_text().as_deref() != Some(undo_tip.as_str()) {
            ui.undo_button.set_tooltip_text(Some(&undo_tip));
        }
        let can_redo = app.history.can_redo();
        ui.redo_button.set_sensitive(can_redo);
        let redo_tip = app
            .history
            .redo_label()
            .map(|label| format!("Redo {label}"))
            .unwrap_or_else(|| "Nothing to redo".to_string());
        if ui.redo_button.tooltip_text().as_deref() != Some(redo_tip.as_str()) {
            ui.redo_button.set_tooltip_text(Some(&redo_tip));
        }
    }

    // Output state and timers (status bar, left side)
    let (
        rec_paused,
        rec_elapsed,
        stream_reconnecting,
        stream_elapsed,
        stream_bitrate,
        profile_name,
    ) = {
        let app = app_rc.borrow();
        (
            app.engine.recording.as_ref().map(|h| h.is_paused()),
            app.engine
                .recording
                .as_ref()
                .map(|h| h.elapsed())
                .unwrap_or(Duration::ZERO),
            app.engine.stream.as_ref().map(|h| h.is_reconnecting()),
            app.engine
                .stream
                .as_ref()
                .map(|h| h.elapsed())
                .unwrap_or(Duration::ZERO),
            app.engine
                .stream
                .as_ref()
                .map(|h| h.total_bitrate_kbps())
                .unwrap_or(0),
            app.profile_name.clone(),
        )
    };
    let rec_active = rec_paused.is_some();
    let stream_active = stream_reconnecting.is_some();
    if rec_active {
        ui.record_button.set_label("Stop");
        if !ui.record_button.has_css_class("destructive-action") {
            ui.record_button.add_css_class("destructive-action");
        }
        ui.pause_button.set_visible(true);
        ui.pause_button
            .set_icon_name(if rec_paused.unwrap_or(false) {
                "media-playback-start-symbolic"
            } else {
                "media-playback-pause-symbolic"
            });
    } else {
        ui.record_button.set_label("Record");
        ui.record_button.remove_css_class("destructive-action");
        ui.pause_button.set_visible(false);
    }
    if stream_active {
        ui.stream_button.set_label("Stop Stream");
        if !ui.stream_button.has_css_class("destructive-action") {
            ui.stream_button.add_css_class("destructive-action");
        }
    } else {
        ui.stream_button.set_label("Stream");
        ui.stream_button.remove_css_class("destructive-action");
    }
    let primary_mode = if rec_active {
        "recording"
    } else if !stream_active {
        "idle"
    } else {
        "none"
    };
    if ui.last_primary_status_mode != primary_mode {
        if let Some(child) = ui.primary_status_slot.first_child() {
            ui.primary_status_slot.remove(&child);
        }
        match primary_mode {
            "recording" => ui.primary_status_slot.append(&ui.status_recording.root),
            "idle" => ui.primary_status_slot.append(&ui.status_idle.root),
            _ => {}
        }
        ui.last_primary_status_mode = primary_mode;
    }
    if let Some(paused) = rec_paused {
        ui.status_recording.set_icon(if paused {
            "media-playback-pause-symbolic"
        } else {
            "media-record-symbolic"
        });
        ui.status_recording
            .set_text(&camerino_host::metrics::recording_status_text(
                paused,
                rec_elapsed,
            ));
    }
    ui.status_streaming.set_visible(stream_active);
    if let Some(reconnecting) = stream_reconnecting {
        ui.status_streaming.set_icon(if reconnecting {
            "network-offline-symbolic"
        } else {
            "network-transmit-receive-symbolic"
        });
        let icon_class = if reconnecting {
            "reconnecting"
        } else {
            "streaming"
        };
        if ui.last_stream_icon_class != icon_class {
            ui.status_streaming
                .icon
                .remove_css_class(ui.last_stream_icon_class);
            ui.status_streaming.icon.add_css_class(icon_class);
            ui.last_stream_icon_class = icon_class;
        }
        ui.status_streaming
            .set_text(&camerino_host::metrics::streaming_status_text(
                reconnecting,
                stream_elapsed,
                stream_bitrate,
            ));
    }
    let profile_text = format!("Profile: {profile_name}");
    if ui.profile_label.text() != profile_text {
        ui.profile_label.set_text(&profile_text);
    }

    // Render/process metrics (status bar, right side): sampled at 1 Hz only while visible.
    let visible_now = app_rc.borrow().window_visible;
    if visible_now != ui.metrics_active {
        ui.metrics_active = visible_now;
        ui.gpu_monitor.set_active(visible_now);
        ui.system_monitor.set_active(visible_now);
        if visible_now {
            ui.last_metrics_tick = now - Duration::from_secs(1);
        }
    }
    let outputs_active = rec_active || stream_active;
    if visible_now && now.duration_since(ui.last_metrics_tick) >= Duration::from_secs(1) {
        ui.last_metrics_tick = now;
        if let Some(snapshot) = ui.system_monitor.latest() {
            ui.cpu_percent = snapshot.cpu_percent;
            ui.ram_mb = snapshot.ram_mb;
        }
        if outputs_active {
            ui.fps_measured = app_rc.borrow().engine.measured_output_fps(now);
        }
    }
    if outputs_active != ui.last_outputs_active {
        ui.last_outputs_active = outputs_active;
        ui.fps_measured = if outputs_active {
            app_rc.borrow().engine.measured_output_fps(now)
        } else {
            0.0
        };
    }
    ui.metric_fps.set_text(&camerino_host::metrics::format_fps(
        outputs_active,
        ui.fps_measured,
        profile_snapshot.canvas.fps.max(1) as f64,
    ));
    match camerino_host::metrics::format_gpu(ui.gpu_monitor.reading()) {
        Some(text) => {
            ui.metric_gpu.set_visible(true);
            ui.metric_gpu.set_text(&text);
        }
        None => ui.metric_gpu.set_visible(false),
    }
    ui.metric_cpu
        .set_text(&camerino_host::metrics::format_cpu(ui.cpu_percent));
    ui.metric_ram
        .set_text(&camerino_host::metrics::format_ram(ui.ram_mb));

    // Transition controls sync
    let selected_idx = TRANSITION_IDS
        .iter()
        .position(|id| *id == profile_snapshot.transitions.selected)
        .unwrap_or(1) as u32;
    ui.syncing_transition.set(true);
    if ui.transition_dropdown.selected() != selected_idx {
        ui.transition_dropdown.set_selected(selected_idx);
    }
    let sel_id = TRANSITION_IDS[selected_idx as usize];
    let dur_val = if sel_id.starts_with("slide_") {
        profile_snapshot.transitions.slide_duration_ms
    } else {
        profile_snapshot.transitions.fade_duration_ms
    } as f64;
    if (ui.duration_spin.value() - dur_val).abs() > 0.5 {
        ui.duration_spin.set_value(dur_val);
    }
    ui.duration_spin.set_sensitive(matches!(
        sel_id,
        "fade" | "random" | "slide_left" | "slide_right" | "slide_up" | "slide_down"
    ));
    ui.syncing_transition.set(false);

    // Mute status label in inspector
    {
        let status_info = ui.inspector_status.borrow().clone();
        if let Some((sid, label)) = status_info {
            let status = app_rc
                .borrow()
                .engine
                .capture_status(&sid)
                .unwrap_or_default();
            if label.text() != status {
                label.set_text(&status);
            }
        }
    }

    // VU meters (~10 fps)
    if visible_now && now.duration_since(ui.last_meter_tick) >= Duration::from_millis(50) {
        ui.last_meter_tick = now;
        let peaks = app_rc.borrow().engine.audio.peaks();
        let vus = ui.mixer_vus.borrow();
        let mut any_changed = false;
        for (id, cell) in vus.iter() {
            let lv = if id == "__master__" {
                peaks.master
            } else {
                peaks.channels.get(id).copied().unwrap_or(0.0)
            };
            if (cell.get() - lv).abs() > 0.002 {
                cell.set(lv);
                any_changed = true;
            }
        }
        if any_changed {
            redraw_mixer_vus(&ui);
        }
    }

    // Slow tick: window title etc.
    if now.duration_since(ui.last_slow_tick) >= Duration::from_millis(500) {
        ui.last_slow_tick = now;
        ui.monitor_refresh_mhz = monitor_refresh_rate_mhz(&ui.window);
    }

    put_ui(ui);
}

fn redraw_mixer_vus(ui: &Ui) {
    // Find DrawingAreas inside channel strips (the second child of each strip).
    let mut child = ui.mixer_box.first_child();
    while let Some(widget) = child {
        if let Some(strip) = widget.downcast_ref::<gtk4::Box>() {
            let mut c = strip.first_child();
            while let Some(inner) = c {
                if let Some(area) = inner.downcast_ref::<gtk4::DrawingArea>() {
                    area.queue_draw();
                }
                c = inner.next_sibling();
            }
        }
        child = widget.next_sibling();
    }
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

    #[allow(clippy::too_many_arguments)]
    fn confirm_stream(
        &self,
        app_rc: &Rc<RefCell<App>>,
        action: PendingStreamAction,
        heading: &str,
        body: String,
        confirm_label: &str,
        destructive: bool,
        reply: Option<SyncSender<Response>>,
    ) {
        App::show_window(app_rc);
        let Some(parent) = ui_window() else {
            let _ = camerino_host::app::finish_stream_reply(
                reply,
                Err("Camerino window is not available".to_string()),
            );
            return;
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
        PENDING_CONFIRM.with(|cell| {
            *cell.borrow_mut() = Some(PendingConfirm {
                dialog: dialog.clone(),
                reply,
                action,
            })
        });
        let app_rc_cb = app_rc.clone();
        dialog.choose(Some(&parent), None::<&gio::Cancellable>, move |choice| {
            let pending = PENDING_CONFIRM.with(|cell| cell.borrow_mut().take());
            let Some(pending) = pending else {
                return;
            };
            if choice.as_str() == "confirm" {
                let res = match pending.action {
                    PendingStreamAction::Start => app_rc_cb.borrow_mut().start_stream_now(),
                    PendingStreamAction::Stop => app_rc_cb.borrow_mut().stop_stream_now(),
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

    fn approx_ms(d: Duration, expected: f64) {
        assert!((d.as_secs_f64() * 1000.0 - expected).abs() < 0.01);
    }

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
    fn preview_period_respects_configured_rate_and_monitor_refresh() {
        approx_ms(preview_period(30, 60_000), 1000.0 / 30.0);
        approx_ms(preview_period(60, 60_000), 1000.0 / 60.0);
        approx_ms(preview_period(60, 59_940), 1000.0 / 59.94);
        approx_ms(preview_period(120, 144_000), 1000.0 / 120.0);
        approx_ms(preview_period(144, 144_000), 1000.0 / 144.0);
    }

    #[test]
    fn preview_period_falls_back_to_60hz_when_refresh_is_unknown() {
        approx_ms(preview_period(30, 0), 1000.0 / 30.0);
        approx_ms(preview_period(120, 0), 1000.0 / 60.0);
        approx_ms(preview_period(1, 0), 1000.0);
    }

    #[test]
    fn preview_fps_upper_bound_follows_monitor_refresh() {
        assert_eq!(max_configurable_preview_fps(60_000), 60);
        assert_eq!(max_configurable_preview_fps(59_940), 60);
        assert_eq!(max_configurable_preview_fps(143_981), 144);
        assert_eq!(max_configurable_preview_fps(0), 60);
        assert_eq!(max_configurable_preview_fps(500), 1);
    }
}
