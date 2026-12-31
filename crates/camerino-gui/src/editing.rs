use super::*;

pub(crate) fn helper_grid() -> gtk4::Grid {
    let grid = gtk4::Grid::new();
    grid.set_row_spacing(6);
    grid.set_column_spacing(8);
    grid
}

pub(crate) fn attach_row(
    grid: &gtk4::Grid,
    row: i32,
    label: &str,
    widget: &impl IsA<gtk4::Widget>,
) {
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_xalign(0.0);
    lbl.add_css_class("dim-label");
    grid.attach(&lbl, 0, row, 1, 1);
    widget.set_hexpand(true);
    grid.attach(widget, 1, row, 1, 1);
}

pub(crate) fn parse_hex_color_rgba(text: &str) -> Option<gtk4::gdk::RGBA> {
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

pub(crate) fn parse_hex_rgb(text: &str) -> Option<gtk4::gdk::RGBA> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&digits[range], 16).ok();
    let r = channel(0..2)?;
    let g = channel(2..4)?;
    let b = channel(4..6)?;
    Some(rgba_from_rgb([r, g, b, 255]))
}

pub(crate) fn rgba_from_rgb([r, g, b, a]: [u8; 4]) -> gtk4::gdk::RGBA {
    gtk4::gdk::RGBA::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        f32::from(a) / 255.0,
    )
}

pub(crate) fn format_hex_color(color: &gtk4::gdk::RGBA) -> String {
    pub(crate) fn byte(value: f32) -> u8 {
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
pub(crate) fn color_picker_field<F>(
    initial: &str,
    button_tooltip: &str,
    sensitive: bool,
    app_rc: &Rc<RefCell<App>>,
    apply: F,
) -> gtk4::Box
where
    F: Fn(&mut App, &str, bool) + 'static,
{
    color_picker_field_ex(initial, button_tooltip, sensitive, app_rc, true, apply)
}

pub(crate) fn color_picker_field_rgb<F>(
    initial: &str,
    button_tooltip: &str,
    sensitive: bool,
    app_rc: &Rc<RefCell<App>>,
    apply: F,
) -> gtk4::Box
where
    F: Fn(&mut App, &str, bool) + 'static,
{
    color_picker_field_ex(initial, button_tooltip, sensitive, app_rc, false, apply)
}

fn color_picker_field_ex<F>(
    initial: &str,
    button_tooltip: &str,
    sensitive: bool,
    app_rc: &Rc<RefCell<App>>,
    with_alpha: bool,
    apply: F,
) -> gtk4::Box
where
    F: Fn(&mut App, &str, bool) + 'static,
{
    let parse = move |text: &str| {
        if with_alpha {
            parse_hex_color_rgba(text)
        } else {
            parse_hex_rgb(text)
        }
    };
    let format = move |color: &gtk4::gdk::RGBA| {
        if with_alpha {
            format_hex_color(color)
        } else {
            let mut s = format_hex_color(color);
            if s.len() == 10 {
                s.truncate(7);
            }
            s
        }
    };
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let dialog = gtk4::ColorDialog::builder()
        .title("Choose Color")
        .modal(true)
        .with_alpha(with_alpha)
        .build();
    let button = gtk4::ColorDialogButton::new(Some(dialog));
    button.set_tooltip_text(Some(button_tooltip));
    button.set_sensitive(sensitive);
    button.set_valign(gtk4::Align::Center);
    let entry = gtk4::Entry::new();
    entry.set_text(initial);
    entry.set_placeholder_text(Some("#RRGGBB"));
    entry.set_tooltip_text(Some(if with_alpha {
        "Hex color (#RRGGBB or #RRGGBBAA)"
    } else {
        "Hex color (#RRGGBB)"
    }));
    entry.set_hexpand(true);
    entry.set_sensitive(sensitive);
    row.append(&button);
    row.append(&entry);

    let parsed_initial = parse(initial);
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
    let stored = Rc::new(RefCell::new(
        parse(initial)
            .map(|rgba| format(&rgba))
            .unwrap_or_else(|| initial.to_string()),
    ));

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
            match parse(&text) {
                Some(rgba) => {
                    entry.remove_css_class("field-error");
                    setting_swatch.set(true);
                    button.set_rgba(&rgba);
                    setting_swatch.set(false);
                    let canonical = format(&rgba);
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
            let canonical = format(&button.rgba());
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
            match parse(&text) {
                Some(rgba) => {
                    let canonical = format(&rgba);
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
                    if parse(&restore).is_none() {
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

pub(crate) fn spin_new(min: f64, max: f64, step: f64, digits: u32) -> gtk4::SpinButton {
    let s = gtk4::SpinButton::with_range(min, max, step);
    s.set_digits(digits);
    s.set_numeric(true);
    s
}

pub(crate) fn clamped_spin_value(value: f32, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        (value as f64).clamp(min, max)
    } else {
        fallback
    }
}

pub(crate) struct EncoderControlState {
    presets: Vec<EncoderPreset>,
    tunes: Vec<EncoderTune>,
    profiles: Vec<EncoderProfile>,
    multipasses: Vec<EncoderMultipass>,
    aqs: Vec<EncoderAq>,
}

#[derive(Clone)]
pub(crate) struct EncoderControls {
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

pub(crate) fn dropdown_from_options<T: Copy>(
    options: &[T],
    label: fn(T) -> &'static str,
) -> gtk4::DropDown {
    let labels: Vec<&str> = options.iter().map(|value| label(*value)).collect();
    gtk4::DropDown::from_strings(&labels)
}

pub(crate) fn set_dropdown_options<T: Copy + PartialEq>(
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
    pub(crate) fn new(codec: EncoderCodec, output: EncoderOutput, config: &EncoderConfig) -> Self {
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

    pub(crate) fn set_from_config(
        &self,
        codec: EncoderCodec,
        output: EncoderOutput,
        config: &EncoderConfig,
    ) {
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

    pub(crate) fn current_config(&self) -> EncoderConfig {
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

    pub(crate) fn codec_changed(&self, codec: EncoderCodec, output: EncoderOutput) {
        let config = self.current_config();
        self.set_from_config(codec, output, &config);
    }
}

pub(crate) fn encoder_options_expander(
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

pub(crate) fn refresh_rendered_size_spins(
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

pub(crate) fn update_placement(
    app: &mut App,
    source_id: &str,
    f: impl FnOnce(&mut SourcePlacement),
) -> bool {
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

pub(crate) fn handle_canvas_point(rect: bounds::Rect, handle: ResizeHandle) -> (f32, f32) {
    let x = if handle.moves_left() {
        rect.x
    } else if handle.moves_right() {
        rect.x + rect.w
    } else {
        rect.x + rect.w / 2.0
    };
    let y = if handle.moves_top() {
        rect.y
    } else if handle.moves_bottom() {
        rect.y + rect.h
    } else {
        rect.y + rect.h / 2.0
    };
    (x, y)
}

pub(crate) fn local_point_to_screen(
    rect: bounds::Rect,
    local_x: f32,
    local_y: f32,
    rotation: f32,
    scale: f64,
    off_x: f64,
    off_y: f64,
) -> (f64, f64) {
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let (x, y) = bounds::rotate_point(local_x, local_y, cx, cy, rotation);
    (off_x + x as f64 * scale, off_y + y as f64 * scale)
}

pub(crate) fn handle_screen_point(
    rect: bounds::Rect,
    handle: ResizeHandle,
    scale: f64,
    off_x: f64,
    off_y: f64,
    rotation: f32,
) -> (f64, f64) {
    let (x, y) = handle_canvas_point(rect, handle);
    local_point_to_screen(rect, x, y, rotation, scale, off_x, off_y)
}

pub(crate) fn rotate_handle_screen_point(
    rect: bounds::Rect,
    scale: f64,
    off_x: f64,
    off_y: f64,
    rotation: f32,
) -> (f64, f64) {
    let (lx, ly) = handle_canvas_point(rect, ResizeHandle::Top);
    let (sx, sy) = local_point_to_screen(rect, lx, ly, rotation, scale, off_x, off_y);
    let (dx, dy) = bounds::rotate_vector(0.0, -1.0, rotation);
    (
        sx + dx as f64 * ROTATE_HANDLE_GAP_PX,
        sy + dy as f64 * ROTATE_HANDLE_GAP_PX,
    )
}

#[allow(clippy::too_many_arguments)]
fn point_hits_handle(
    rect: bounds::Rect,
    scale: f64,
    off_x: f64,
    off_y: f64,
    px: f64,
    py: f64,
    rotation: f32,
    handle: CanvasHandle,
) -> bool {
    let (hx, hy) = match handle {
        CanvasHandle::Resize(handle) => {
            handle_screen_point(rect, handle, scale, off_x, off_y, rotation)
        }
        CanvasHandle::Rotate => rotate_handle_screen_point(rect, scale, off_x, off_y, rotation),
    };
    let dx = px - hx;
    let dy = py - hy;
    dx * dx + dy * dy <= HANDLE_HIT_RADIUS_PX * HANDLE_HIT_RADIUS_PX
}

pub(crate) fn hit_test_handle(
    rect: bounds::Rect,
    scale: f64,
    off_x: f64,
    off_y: f64,
    px: f64,
    py: f64,
    rotation: f32,
) -> Option<ResizeHandle> {
    let radius = HANDLE_HIT_RADIUS_PX;
    let mut best: Option<(f64, ResizeHandle)> = None;
    for handle in ResizeHandle::ALL {
        let (hx, hy) = handle_screen_point(rect, handle, scale, off_x, off_y, rotation);
        let dx = px - hx;
        let dy = py - hy;
        let dist2 = dx * dx + dy * dy;
        if dist2 > radius * radius {
            continue;
        }
        if best.is_none_or(|(best_dist, _)| dist2 < best_dist) {
            best = Some((dist2, handle));
        }
    }
    best.map(|(_, handle)| handle)
}

pub(crate) fn selected_handle_at(
    app: &App,
    scale: f64,
    off_x: f64,
    off_y: f64,
    px: f64,
    py: f64,
) -> Option<(String, bounds::Rect, f32, CanvasHandle)> {
    let scene_id = app.editor_scene_id();
    let selected = app.selected_source_id.as_ref()?;
    let scene = app.profile.scene(&scene_id)?;
    let placement = scene.placements.iter().find(|p| &p.source_id == selected)?;
    if !placement.visible || placement.locked {
        return None;
    }
    if app
        .profile
        .source(&placement.source_id)
        .is_some_and(|source| source.kind.is_audio())
    {
        return None;
    }
    let rect = bounds::placement_box(placement);
    let rotation = bounds::normalize_rotation(placement.rotation);
    let handle = if let Some(handle) = hit_test_handle(rect, scale, off_x, off_y, px, py, rotation)
    {
        CanvasHandle::Resize(handle)
    } else if point_hits_handle(
        rect,
        scale,
        off_x,
        off_y,
        px,
        py,
        rotation,
        CanvasHandle::Rotate,
    ) {
        CanvasHandle::Rotate
    } else {
        return None;
    };
    Some((placement.source_id.clone(), rect, rotation, handle))
}

pub(crate) fn placement_hit_at(app: &App, cx: f64, cy: f64) -> Option<(String, bounds::Rect, f32)> {
    let scene_id = app.editor_scene_id();
    let scene = app.profile.scene(&scene_id)?;
    for placement in scene.placements.iter().rev() {
        if !placement.visible || placement.locked {
            continue;
        }
        if app
            .profile
            .source(&placement.source_id)
            .is_some_and(|source| source.kind.is_audio())
        {
            continue;
        }
        if bounds::placement_contains(placement, cx as f32, cy as f32) {
            return Some((
                placement.source_id.clone(),
                bounds::placement_box(placement),
                bounds::normalize_rotation(placement.rotation),
            ));
        }
    }
    None
}

pub(crate) fn effective_resize_handle(
    orig: bounds::Rect,
    rect: bounds::Rect,
    handle: ResizeHandle,
) -> ResizeHandle {
    let mut effective = handle;
    if handle.moves_right() {
        let anchor = orig.x;
        let no_flip = (rect.x - anchor).abs();
        let flipped = (rect.x + rect.w - anchor).abs();
        if flipped + 1e-4 < no_flip {
            effective = effective.flip_x();
        }
    } else if handle.moves_left() {
        let anchor = orig.x + orig.w;
        let no_flip = (rect.x + rect.w - anchor).abs();
        let flipped = (rect.x - anchor).abs();
        if flipped + 1e-4 < no_flip {
            effective = effective.flip_x();
        }
    }
    if handle.moves_bottom() {
        let anchor = orig.y;
        let no_flip = (rect.y - anchor).abs();
        let flipped = (rect.y + rect.h - anchor).abs();
        if flipped + 1e-4 < no_flip {
            effective = effective.flip_y();
        }
    } else if handle.moves_top() {
        let anchor = orig.y + orig.h;
        let no_flip = (rect.y + rect.h - anchor).abs();
        let flipped = (rect.y - anchor).abs();
        if flipped + 1e-4 < no_flip {
            effective = effective.flip_y();
        }
    }
    effective
}

pub(crate) fn handle_cursor_name(handle: ResizeHandle, rotation: f32) -> &'static str {
    let base = match handle {
        ResizeHandle::Right => 0.0,
        ResizeHandle::BottomRight => 45.0,
        ResizeHandle::Bottom => 90.0,
        ResizeHandle::BottomLeft => 135.0,
        ResizeHandle::Left => 180.0,
        ResizeHandle::TopLeft => 225.0,
        ResizeHandle::Top => 270.0,
        ResizeHandle::TopRight => 315.0,
    };
    let deg = (base + rotation).rem_euclid(360.0);
    let octant = ((deg / 45.0).round() as i32).rem_euclid(8);
    match octant {
        0 | 4 => "ew-resize",
        2 | 6 => "ns-resize",
        1 | 5 => "nwse-resize",
        _ => "nesw-resize",
    }
}

pub(crate) fn set_editor_cursor(
    area: &gtk4::DrawingArea,
    drag: &Rc<RefCell<DragState>>,
    cursor: Option<&'static str>,
) {
    let mut d = drag.borrow_mut();
    if d.cursor != cursor {
        d.cursor = cursor;
        area.set_cursor_from_name(cursor);
    }
}

pub(crate) fn apply_drag_at(
    app_rc: &Rc<RefCell<App>>,
    drag: &Rc<RefCell<DragState>>,
    area: &gtk4::DrawingArea,
    cx: f32,
    cy: f32,
    modifiers: DragModifiers,
) -> bool {
    let DragModifiers {
        ctrl,
        shift,
        finalize,
    } = modifiers;
    let (mode, id, start, orig, orig_rotation, start_angle) = {
        let d = drag.borrow();
        if !d.active || !d.dragging || d.mode == DragMode::None {
            return false;
        }
        let Some(id) = d.source_id.clone() else {
            return false;
        };
        (
            d.mode,
            id,
            d.start_canvas,
            d.orig,
            d.orig_rotation,
            d.start_angle,
        )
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
                    placements.push(bounds::placement_visual_box(p));
                }
            }
        }
    }
    let dx = cx - start.0;
    let dy = cy - start.1;
    let threshold = snapping_cfg.distance_px as f32 / scale;
    let orig_rect = bounds::Rect {
        x: orig.0,
        y: orig.1,
        w: orig.2,
        h: orig.3,
    };
    let rotation = bounds::normalize_rotation(orig_rotation);
    let pivot_x = orig_rect.x + orig_rect.w * 0.5;
    let pivot_y = orig_rect.y + orig_rect.h * 0.5;
    let orig_aabb = bounds::rotated_rect_aabb(orig_rect, pivot_x, pivot_y, rotation);
    let (changed, guides) = if mode == DragMode::Rotate {
        let current_angle = (cy - pivot_y).atan2(cx - pivot_x).to_degrees();
        let mut angle = orig_rotation + (current_angle - start_angle);
        if shift {
            angle = (angle / ROTATION_SNAP_DEGREES).round() * ROTATION_SNAP_DEGREES;
        }
        let angle = bounds::normalize_rotation(angle);
        let changed = update_placement(&mut app, &id, |p| p.rotation = angle);
        (changed, camerino_model::snapping::SnapGuides::default())
    } else {
        let result = match mode {
            DragMode::Move => {
                let raw = bounds::Rect {
                    x: orig_aabb.x + dx,
                    y: orig_aabb.y + dy,
                    w: orig_aabb.w,
                    h: orig_aabb.h,
                };
                if snap_enabled {
                    camerino_model::snapping::snap_rect(
                        raw,
                        camerino_model::snapping::SnapMode::Move,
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
                }
            }
            DragMode::Resize(handle) => {
                if rotation == 0.0 {
                    camerino_model::snapping::resize_rect(
                        orig_rect,
                        camerino_model::snapping::ResizeSpec {
                            handle,
                            dx,
                            dy,
                            keep_aspect: shift && handle.is_corner(),
                            finalize,
                        },
                        camerino_model::snapping::SnapContext {
                            canvas: (cw as f32, ch as f32),
                            placements: &placements,
                            threshold,
                            snap_to_canvas: snap_enabled && snapping_cfg.snap_to_canvas,
                            snap_to_placements: snap_enabled && snapping_cfg.snap_to_placements,
                        },
                    )
                } else {
                    let (local_dx, local_dy) = bounds::rotate_vector(dx, dy, -rotation);
                    let resized = camerino_model::snapping::resize_rect(
                        orig_rect,
                        camerino_model::snapping::ResizeSpec {
                            handle,
                            dx: local_dx,
                            dy: local_dy,
                            keep_aspect: shift && handle.is_corner(),
                            finalize,
                        },
                        camerino_model::snapping::SnapContext {
                            canvas: (cw as f32, ch as f32),
                            placements: &[],
                            threshold: 0.0,
                            snap_to_canvas: false,
                            snap_to_placements: false,
                        },
                    );
                    let anchor = handle.anchor_point(orig_rect);
                    let adjusted =
                        bounds::keep_anchor_after_resize(orig_rect, resized.rect, anchor, rotation);
                    camerino_model::snapping::SnapResult {
                        rect: adjusted,
                        guides: resized.guides,
                    }
                }
            }
            DragMode::None | DragMode::Rotate => unreachable!(),
        };
        let changed = match mode {
            DragMode::Move => {
                let applied_x = result.rect.x - orig_aabb.x;
                let applied_y = result.rect.y - orig_aabb.y;
                update_placement(&mut app, &id, |p| {
                    p.x = orig.0 + applied_x;
                    p.y = orig.1 + applied_y;
                })
            }
            DragMode::Resize(_) => update_placement(&mut app, &id, |p| {
                p.x = result.rect.x;
                p.y = result.rect.y;
                if p.bounds_mode.is_active() {
                    p.bounds_w = result.rect.w;
                    p.bounds_h = result.rect.h;
                } else {
                    p.w = result.rect.w;
                    p.h = result.rect.h;
                }
            }),
            _ => false,
        };
        (changed, result.guides)
    };
    if changed {
        let profile = app.profile.clone();
        app.engine.apply_profile(&profile);
    }
    drop(app);
    let mut d = drag.borrow_mut();
    d.last_canvas = (cx, cy);
    d.last_ctrl = ctrl;
    d.last_shift = shift;
    d.guides = guides;
    changed
}
