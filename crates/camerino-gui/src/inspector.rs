use super::*;

fn update_background_removal(
    app: &mut App,
    source_id: &str,
    edit: impl FnOnce(&mut BackgroundRemovalConfig),
) -> bool {
    let Some(source) = app.profile.source_mut(source_id) else {
        return false;
    };
    if let SourceKind::Camera {
        background_removal, ..
    } = &mut source.kind
    {
        edit(background_removal);
        true
    } else {
        false
    }
}

fn attach_background_removal_slider(
    grid: &gtk4::Grid,
    row: i32,
    label: &str,
    initial: f32,
    app_rc: &Rc<RefCell<App>>,
    source_id: &str,
    field: usize,
) -> (gtk4::Scale, gtk4::SpinButton) {
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_xalign(0.0);
    lbl.add_css_class("dim-label");
    grid.attach(&lbl, 0, row, 1, 1);
    let value = clamped_spin_value(initial, 0.0, 100.0, 20.0);
    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_valign(gtk4::Align::Center);
    scale.set_value(value);
    let spin = spin_new(0.0, 100.0, 1.0, 1);
    spin.set_width_chars(8);
    spin.set_halign(gtk4::Align::End);
    spin.set_valign(gtk4::Align::Center);
    spin.set_value(value);
    grid.attach(&scale, 1, row, 1, 1);
    grid.attach(&spin, 2, row, 1, 1);
    break_coalesce_on_focus_leave(&scale, app_rc);
    break_coalesce_on_focus_leave(&spin, app_rc);
    let updating = Rc::new(Cell::new(false));
    {
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        let updating = updating.clone();
        let spin_sync = spin.clone();
        scale.connect_value_changed(move |s| {
            if updating.get() {
                return;
            }
            let value = s.value() as f32;
            updating.set(true);
            spin_sync.set_value(s.value());
            updating.set(false);
            let mut app = app_rc.borrow_mut();
            if update_background_removal(&mut app, &source_id, |cfg| {
                if field == 0 {
                    cfg.feather = value;
                } else {
                    cfg.smoothing = value;
                }
            }) {
                let key = format!("background-removal:{source_id}:{field}");
                app.apply_live("Edit Background Removal", Some(&key));
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let source_id = source_id.to_string();
        let updating = updating.clone();
        let scale_sync = scale.clone();
        spin.connect_value_changed(move |s| {
            if updating.get() {
                return;
            }
            let value = s.value() as f32;
            updating.set(true);
            scale_sync.set_value(s.value());
            updating.set(false);
            let mut app = app_rc.borrow_mut();
            if update_background_removal(&mut app, &source_id, |cfg| {
                if field == 0 {
                    cfg.feather = value;
                } else {
                    cfg.smoothing = value;
                }
            }) {
                let key = format!("background-removal:{source_id}:{field}");
                app.apply_live("Edit Background Removal", Some(&key));
            }
        });
    }
    (scale, spin)
}

pub(crate) fn rebuild_inspector(ui: &Ui, app_rc: &Rc<RefCell<App>>) {
    clear_box(&ui.inspector_box);
    *ui.inspector_status.borrow_mut() = None;
    *ui.inspector_background_status.borrow_mut() = None;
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

    if src.kind.supports_shutdown_when_not_visible() {
        let shutdown_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let shutdown_label = gtk4::Label::new(Some("Shutdown when not visible"));
        shutdown_label.set_xalign(0.0);
        shutdown_label.set_hexpand(true);
        let shutdown_switch = gtk4::Switch::new();
        shutdown_switch.set_active(src.shutdown_when_not_visible);
        shutdown_switch.set_tooltip_text(Some(
            "Stop this source while it is not visible and recreate it when shown",
        ));
        {
            let app_rc = app_rc.clone();
            let id = id.clone();
            shutdown_switch.connect_state_set(move |_, active| {
                let mut app = app_rc.borrow_mut();
                let mut changed = false;
                if let Some(source) = app.profile.source_mut(&id) {
                    if source.shutdown_when_not_visible != active {
                        source.shutdown_when_not_visible = active;
                        if !active {
                            source.wait_until_loaded = false;
                        }
                        changed = true;
                    }
                }
                if changed {
                    app.commit_profile("Toggle Shutdown When Not Visible");
                }
                glib::Propagation::Proceed
            });
        }
        shutdown_row.append(&shutdown_label);
        shutdown_row.append(&shutdown_switch);
        ui.inspector_box.append(&shutdown_row);

        if src.shutdown_when_not_visible {
            let wait_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let wait_label = gtk4::Label::new(Some("Wait until loaded before scene change"));
            wait_label.set_xalign(0.0);
            wait_label.set_hexpand(true);
            wait_label.set_wrap(true);
            let wait_switch = gtk4::Switch::new();
            wait_switch.set_active(src.wait_until_loaded);
            wait_switch.set_valign(gtk4::Align::Center);
            wait_switch.set_tooltip_text(Some(
                "Wait for this source to be loaded before applying a scene change",
            ));
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                wait_switch.connect_state_set(move |_, active| {
                    let mut app = app_rc.borrow_mut();
                    let mut changed = false;
                    if let Some(source) = app.profile.source_mut(&id) {
                        if source.wait_until_loaded != active {
                            source.wait_until_loaded = active;
                            changed = true;
                        }
                    }
                    if changed {
                        app.commit_profile("Toggle Wait Until Loaded");
                    }
                    glib::Propagation::Proceed
                });
            }
            wait_row.append(&wait_label);
            wait_row.append(&wait_switch);
            ui.inspector_box.append(&wait_row);
        }
    }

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
    let rotation_spin = spin_new(-180.0, 180.0, 1.0, 2);
    rotation_spin.set_value(placement.rotation as f64);
    rotation_spin.set_tooltip_text(Some("Degrees, clockwise"));
    attach_row(&grid, 4, "Rotation", &rotation_spin);
    break_coalesce_on_focus_leave(&rotation_spin, app_rc);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        let syncing = Cell::new(false);
        rotation_spin.connect_value_changed(move |s| {
            if syncing.get() {
                return;
            }
            let raw = s.value() as f32;
            let value = bounds::normalize_rotation(raw);
            let mut app = app_rc.borrow_mut();
            update_placement(&mut app, &id, |p| p.rotation = value);
            let key = format!("rotation:{}:{id}", app.editor_scene_id());
            app.apply_live("Rotate Source", Some(&key));
            if (raw - value).abs() > 1e-4 {
                syncing.set(true);
                s.set_value(value as f64);
                syncing.set(false);
            }
        });
    }
    ui.inspector_box.append(&grid);

    // Flip toggles
    let flip_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let flip_h_button = gtk4::ToggleButton::with_label("Flip horizontal");
    flip_h_button.set_active(placement.flip_horizontal);
    flip_h_button.set_hexpand(true);
    let flip_v_button = gtk4::ToggleButton::with_label("Flip vertical");
    flip_v_button.set_active(placement.flip_vertical);
    flip_v_button.set_hexpand(true);
    if matches!(&src.kind, SourceKind::SolidColor { .. }) {
        flip_h_button.set_sensitive(false);
        flip_v_button.set_sensitive(false);
        flip_h_button.set_tooltip_text(Some("Solid Color is uniform; flipping has no effect"));
        flip_v_button.set_tooltip_text(Some("Solid Color is uniform; flipping has no effect"));
    } else {
        flip_h_button.set_tooltip_text(Some("Mirror the source content horizontally"));
        flip_v_button.set_tooltip_text(Some("Mirror the source content vertically"));
    }
    for (button, horizontal, label) in [
        (&flip_h_button, true, "Flip Horizontal"),
        (&flip_v_button, false, "Flip Vertical"),
    ] {
        let app_rc = app_rc.clone();
        let id = id.clone();
        button.connect_toggled(move |button| {
            let active = button.is_active();
            let mut app = app_rc.borrow_mut();
            let mut changed = false;
            update_placement(&mut app, &id, |p| {
                let current = if horizontal {
                    p.flip_horizontal
                } else {
                    p.flip_vertical
                };
                if current != active {
                    if horizontal {
                        p.toggle_flip_horizontal();
                    } else {
                        p.toggle_flip_vertical();
                    }
                    changed = true;
                }
            });
            if changed {
                app.commit_profile(label);
            }
        });
    }
    flip_row.append(&flip_h_button);
    flip_row.append(&flip_v_button);
    ui.inspector_box.append(&flip_row);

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

    // Drop Shadow
    let drop_shadow_title = gtk4::Label::new(Some("Drop Shadow"));
    drop_shadow_title.set_xalign(0.0);
    drop_shadow_title.add_css_class("dim-label");
    ui.inspector_box.append(&drop_shadow_title);
    let drop_shadow_grid = helper_grid();
    let drop_shadow_switch = gtk4::Switch::new();
    drop_shadow_switch.set_active(placement.drop_shadow_enabled);
    drop_shadow_switch.set_halign(gtk4::Align::Start);
    drop_shadow_switch.set_tooltip_text(Some(
        "Cast an alpha-derived shadow of the source content behind the placement",
    ));
    attach_row(&drop_shadow_grid, 0, "Enabled", &drop_shadow_switch);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        drop_shadow_switch.connect_state_set(move |_, active| {
            let mut app = app_rc.borrow_mut();
            if update_placement(&mut app, &id, |p| p.drop_shadow_enabled = active) {
                app.commit_profile("Toggle Drop Shadow");
            }
            glib::Propagation::Proceed
        });
    }
    let drop_shadow_color_field = color_picker_field(
        &placement.drop_shadow_color,
        "Drop shadow color",
        placement.drop_shadow_enabled,
        app_rc,
        {
            let id = id.clone();
            move |app, color, discrete| {
                if update_placement(app, &id, |p| p.drop_shadow_color = color.to_string()) {
                    let label = "Change Drop Shadow Color";
                    if discrete {
                        app.apply_live(label, None);
                    } else {
                        let key = format!("drop-shadow-color:{}:{id}", app.editor_scene_id());
                        app.apply_live(label, Some(&key));
                    }
                }
            }
        },
    );
    attach_row(&drop_shadow_grid, 1, "Color", &drop_shadow_color_field);
    let drop_shadow_offset_x_spin = spin_new(-2000.0, 2000.0, 1.0, 1);
    drop_shadow_offset_x_spin.set_value(clamped_spin_value(
        placement.drop_shadow_offset_x,
        -2000.0,
        2000.0,
        0.0,
    ));
    drop_shadow_offset_x_spin.set_tooltip_text(Some("Horizontal offset in canvas pixels"));
    let drop_shadow_offset_y_spin = spin_new(-2000.0, 2000.0, 1.0, 1);
    drop_shadow_offset_y_spin.set_value(clamped_spin_value(
        placement.drop_shadow_offset_y,
        -2000.0,
        2000.0,
        4.0,
    ));
    drop_shadow_offset_y_spin.set_tooltip_text(Some("Vertical offset in canvas pixels"));
    let drop_shadow_blur_spin = spin_new(0.0, 1000.0, 0.1, 1);
    drop_shadow_blur_spin.set_value(clamped_spin_value(
        placement.drop_shadow_blur,
        0.0,
        1000.0,
        12.0,
    ));
    drop_shadow_blur_spin.set_tooltip_text(Some(
        "Drop shadow blur radius in canvas pixels (0 is a hard edge)",
    ));
    for (spin, sensitive) in [
        (&drop_shadow_offset_x_spin, placement.drop_shadow_enabled),
        (&drop_shadow_offset_y_spin, placement.drop_shadow_enabled),
        (&drop_shadow_blur_spin, placement.drop_shadow_enabled),
    ] {
        spin.set_sensitive(sensitive);
    }
    attach_row(&drop_shadow_grid, 2, "Offset X", &drop_shadow_offset_x_spin);
    attach_row(&drop_shadow_grid, 3, "Offset Y", &drop_shadow_offset_y_spin);
    attach_row(&drop_shadow_grid, 4, "Blur", &drop_shadow_blur_spin);
    for (field, spin) in [
        (0, drop_shadow_offset_x_spin),
        (1, drop_shadow_offset_y_spin),
        (2, drop_shadow_blur_spin),
    ] {
        break_coalesce_on_focus_leave(&spin, app_rc);
        let app_rc = app_rc.clone();
        let id = id.clone();
        spin.connect_value_changed(move |s| {
            let value = s.value() as f32;
            let mut app = app_rc.borrow_mut();
            update_placement(&mut app, &id, |p| match field {
                0 => p.drop_shadow_offset_x = value,
                1 => p.drop_shadow_offset_y = value,
                _ => p.drop_shadow_blur = value,
            });
            let key = format!("drop-shadow-field:{field}:{}:{id}", app.editor_scene_id());
            app.apply_live("Change Drop Shadow", Some(&key));
        });
    }
    ui.inspector_box.append(&drop_shadow_grid);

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

    let filters_btn = gtk4::Button::with_label("Video Filters…");
    filters_btn.set_halign(gtk4::Align::Start);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        filters_btn.connect_clicked(move |_| {
            open_video_filters_dialog(&app_rc, &id);
        });
    }
    ui.inspector_box.append(&filters_btn);

    let backdrop_filters_btn = gtk4::Button::with_label("Backdrop Filters…");
    backdrop_filters_btn.set_halign(gtk4::Align::Start);
    {
        let app_rc = app_rc.clone();
        let id = id.clone();
        backdrop_filters_btn.connect_clicked(move |_| {
            open_backdrop_filters_dialog(&app_rc, &id);
        });
    }
    ui.inspector_box.append(&backdrop_filters_btn);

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
            mode,
            url,
            path,
            html,
            css,
            js,
            transparent,
            muted,
            base_width,
            base_height,
        } => {
            let grid = helper_grid();
            let mode_dropdown = gtk4::DropDown::from_strings(&["URL", "HTML file", "HTML code"]);
            let mode_name = match mode {
                BrowserMode::Url => "url",
                BrowserMode::File => "file",
                BrowserMode::Html => "html",
            };
            mode_dropdown.set_selected(match mode {
                BrowserMode::Url => 0,
                BrowserMode::File => 1,
                BrowserMode::Html => 2,
            });
            attach_row(&grid, 0, "Input", &mode_dropdown);

            let url_entry = gtk4::Entry::new();
            url_entry.set_text(url);
            url_entry.set_placeholder_text(Some("https://example.com"));
            let url_page = helper_grid();
            attach_row(&url_page, 0, "URL", &url_entry);

            let path_entry = gtk4::Entry::new();
            path_entry.set_text(path);
            path_entry.set_placeholder_text(Some("/path/to/page.html"));
            path_entry.set_hexpand(true);
            let choose_html_btn = gtk4::Button::with_label("Choose HTML file…");
            let file_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            file_row.set_hexpand(true);
            file_row.append(&path_entry);
            file_row.append(&choose_html_btn);
            let file_page = helper_grid();
            attach_row(&file_page, 0, "HTML file", &file_row);

            let html_view = gtk4::TextView::new();
            html_view.buffer().set_text(html);
            let html_scroll = gtk4::ScrolledWindow::new();
            html_scroll.set_min_content_height(120);
            html_scroll.set_hexpand(true);
            html_scroll.set_child(Some(&html_view));
            let html_page = helper_grid();
            attach_row(&html_page, 0, "HTML code", &html_scroll);

            let input_stack = gtk4::Stack::new();
            input_stack.set_hhomogeneous(false);
            input_stack.set_vhomogeneous(false);
            input_stack.set_hexpand(true);
            input_stack.add_named(&url_page, Some("url"));
            input_stack.add_named(&file_page, Some("file"));
            input_stack.add_named(&html_page, Some("html"));
            input_stack.set_visible_child_name(mode_name);
            grid.attach(&input_stack, 0, 1, 2, 1);
            {
                let stack = input_stack.clone();
                mode_dropdown.connect_selected_notify(move |dropdown| {
                    let name = match dropdown.selected() {
                        0 => "url",
                        1 => "file",
                        _ => "html",
                    };
                    stack.set_visible_child_name(name);
                });
            }
            {
                let app_rc = app_rc.clone();
                let path_entry = path_entry.clone();
                choose_html_btn.connect_clicked(move |_| {
                    let entry = path_entry.clone();
                    choose_html_file(&app_rc, "Choose HTML file", move |path| {
                        entry.set_text(&path.to_string_lossy());
                    });
                });
            }

            let bw = spin_new(16.0, 7680.0, 16.0, 0);
            bw.set_value(*base_width as f64);
            attach_row(&grid, 2, "Page width", &bw);
            let bh = spin_new(16.0, 4320.0, 16.0, 0);
            bh.set_value(*base_height as f64);
            attach_row(&grid, 3, "Page height", &bh);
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
            let interact_btn = gtk4::Button::with_label("Interact");
            interact_btn
                .set_tooltip_text(Some("Open an interactive window for this Browser Source"));
            btn_row.append(&apply_btn);
            btn_row.append(&reload_btn);
            btn_row.append(&interact_btn);

            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                apply_btn.connect_clicked(move |_| {
                    let mode = match mode_dropdown.selected() {
                        0 => BrowserMode::Url,
                        1 => BrowserMode::File,
                        _ => BrowserMode::Html,
                    };
                    let url_text = url_entry.text().to_string();
                    let path_text = path_entry.text().to_string();
                    let html_text = html_view
                        .buffer()
                        .text(
                            &html_view.buffer().start_iter(),
                            &html_view.buffer().end_iter(),
                            false,
                        )
                        .to_string();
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
                        let (mut saved_url, mut saved_path, mut saved_html) = match &src.kind {
                            SourceKind::Browser {
                                url, path, html, ..
                            } => (url.clone(), path.clone(), html.clone()),
                            _ => (String::new(), String::new(), String::new()),
                        };
                        match mode {
                            BrowserMode::Url => saved_url = url_text,
                            BrowserMode::File => saved_path = path_text,
                            BrowserMode::Html => saved_html = html_text,
                        }
                        src.kind = SourceKind::Browser {
                            mode,
                            url: saved_url,
                            path: saved_path,
                            html: saved_html,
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
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                interact_btn.connect_clicked(move |_| {
                    open_browser_interaction(&app_rc, &id);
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
            background_removal,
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
                                ..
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

            let bg_title = gtk4::Label::new(Some("Background Removal"));
            bg_title.set_xalign(0.0);
            bg_title.add_css_class("dim-label");
            ui.inspector_box.append(&bg_title);
            let bg_grid = helper_grid();
            let bg_switch = gtk4::Switch::new();
            bg_switch.set_active(background_removal.enabled);
            bg_switch.set_halign(gtk4::Align::Start);
            attach_row(&bg_grid, 0, "Enabled", &bg_switch);
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                bg_switch.connect_state_set(move |_, active| {
                    let mut app = app_rc.borrow_mut();
                    if update_background_removal(&mut app, &id, |cfg| cfg.enabled = active) {
                        app.commit_profile("Toggle Background Removal");
                    }
                    glib::Propagation::Proceed
                });
            }
            let bg_model =
                gtk4::DropDown::from_strings(&["MediaPipe (fast)", "MODNet (high quality)"]);
            bg_model.set_selected(match background_removal.model {
                BackgroundRemovalModel::MediaPipe => 0,
                BackgroundRemovalModel::ModNet => 1,
            });
            attach_row(&bg_grid, 1, "Model", &bg_model);
            {
                let app_rc = app_rc.clone();
                let id = id.clone();
                bg_model.connect_selected_notify(move |dd| {
                    let model = match dd.selected() {
                        1 => BackgroundRemovalModel::ModNet,
                        _ => BackgroundRemovalModel::MediaPipe,
                    };
                    let mut app = app_rc.borrow_mut();
                    if update_background_removal(&mut app, &id, |cfg| cfg.model = model) {
                        app.commit_profile("Change Background Removal Model");
                    }
                });
            }
            let (feather_scale, feather_spin) = attach_background_removal_slider(
                &bg_grid,
                2,
                "Edge feather",
                background_removal.feather,
                app_rc,
                &id,
                0,
            );
            let (smoothing_scale, smoothing_spin) = attach_background_removal_slider(
                &bg_grid,
                3,
                "Temporal smoothing",
                background_removal.smoothing,
                app_rc,
                &id,
                1,
            );
            for widget in [
                bg_model.upcast_ref::<gtk4::Widget>(),
                feather_scale.upcast_ref::<gtk4::Widget>(),
                feather_spin.upcast_ref::<gtk4::Widget>(),
                smoothing_scale.upcast_ref::<gtk4::Widget>(),
                smoothing_spin.upcast_ref::<gtk4::Widget>(),
            ] {
                widget.set_sensitive(background_removal.enabled);
            }
            ui.inspector_box.append(&bg_grid);
            let bg_error = gtk4::Label::new(None);
            bg_error.set_xalign(0.0);
            bg_error.set_wrap(true);
            let (bg_status, bg_downloading) = {
                let app = app_rc.borrow();
                (
                    app.engine.background_removal_status(&id),
                    app.engine.background_removal_downloading(&id),
                )
            };
            if let Some(status) = bg_status {
                bg_error.set_text(&status);
                bg_error.set_visible(true);
                if bg_downloading {
                    bg_error.add_css_class("dim-label");
                } else {
                    bg_error.add_css_class("error");
                }
            } else {
                bg_error.set_visible(false);
            }
            *ui.inspector_background_status.borrow_mut() = Some((id.clone(), bg_error.clone()));
            ui.inspector_box.append(&bg_error);
        }
        SourceKind::AudioInput { .. } | SourceKind::AudioOutput { .. } => {}
    }
    let _ = (canvas_w, canvas_h);
}
