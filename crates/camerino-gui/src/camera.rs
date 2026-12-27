use super::*;

pub(crate) fn notify_error(_app_rc: &Rc<RefCell<App>>, msg: &str) {
    if let Some(t) = ui_toast_overlay() {
        toast(&t, msg);
    } else {
        camerino_host::notify::notify("Camerino error", msg);
    }
}

pub(crate) fn same_camera(a_id: u32, a_name: &str, b_id: u32, b_name: &str) -> bool {
    if !a_name.is_empty() && !b_name.is_empty() {
        return a_name == b_name;
    }
    a_id != 0 && a_id == b_id
}

pub(crate) fn camera_control_group(name: &str) -> &'static str {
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

pub(crate) enum CameraControlWidget {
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
    pub(crate) fn set_sensitive(&self, sensitive: bool) {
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

    pub(crate) fn set_raw_value(&self, control: &camera_v4l2::CameraControl, raw: i64) {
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

pub(crate) struct CameraControlUi {
    control: camera_v4l2::CameraControl,
    widget: CameraControlWidget,
    updating_ui: Rc<Cell<bool>>,
    reset_btn: gtk4::Button,
}

pub(crate) fn commit_camera_spin_edits(spins: &Rc<RefCell<Vec<gtk4::SpinButton>>>) {
    let spins = spins.borrow().clone();
    for spin in spins {
        spin.update();
    }
}

pub(crate) fn camera_integer_tooltip(control: &camera_v4l2::CameraControl, raw: i64) -> String {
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

pub(crate) fn update_camera_controls_state(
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

pub(crate) fn reset_camera_parameter(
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

pub(crate) fn open_camera_settings_dialog(
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    device_path: &str,
) {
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
