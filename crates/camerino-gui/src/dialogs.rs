use super::*;

pub(crate) fn open_filters_dialog(app_rc: &Rc<RefCell<App>>, channel_id: &str) {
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

pub(crate) fn rebuild_filter_rows(
    app_rc: &Rc<RefCell<App>>,
    container: &gtk4::Box,
    channel_id: &str,
) {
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

pub(crate) fn open_stinger_dialog(app_rc: &Rc<RefCell<App>>) {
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

pub(crate) fn open_preferences(app_rc: &Rc<RefCell<App>>) {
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
    let default_dir = config::recording_directory(&profile.recording);
    let dir_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let dir_entry = gtk4::Entry::new();
    dir_entry.set_text(&profile.recording.directory);
    dir_entry.set_placeholder_text(Some("~/Videos/camerino"));
    dir_entry.set_hexpand(true);
    let dir_btn = gtk4::Button::with_label("Browse…");
    {
        let app_rc = app_rc.clone();
        let dir_entry = dir_entry.clone();
        dir_btn.connect_clicked(move |_| {
            let text = dir_entry.text().to_string();
            let trimmed = text.trim();
            let entry_path = if trimmed.is_empty() {
                None
            } else {
                let path = config::expand_tilde(trimmed);
                path.is_dir().then_some(path)
            };
            let initial = entry_path
                .or_else(|| default_dir.is_dir().then(|| default_dir.clone()))
                .or_else(|| nearest_existing_dir(default_dir.clone()));
            let target = dir_entry.clone();
            choose_folder(&app_rc, "Choose recording folder", initial, move |path| {
                target.set_text(&path.to_string_lossy());
            });
        });
    }
    dir_row.append(&dir_entry);
    dir_row.append(&dir_btn);
    attach_row(&rec_grid, 0, "Directory", &dir_row);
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
        "While a stream is active, recording reuses its video and audio encoding and follows the stream's codec, bitrate, keyframe interval, encoder options and audio bitrate. Separate audio tracks are still encoded independently at the stream's audio bitrate.",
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

    // Web (global)
    let web_title = gtk4::Label::new(Some("Web"));
    web_title.add_css_class("heading");
    web_title.set_xalign(0.0);
    content.append(&web_title);
    let web_grid = helper_grid();
    let web_cfg = global.web.clamped();
    let web_enabled_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let web_enabled_lbl = gtk4::Label::new(Some("Enable web interface"));
    web_enabled_lbl.set_xalign(0.0);
    web_enabled_lbl.set_hexpand(true);
    let web_enabled = gtk4::Switch::new();
    web_enabled.set_active(web_cfg.enabled);
    web_enabled_row.append(&web_enabled_lbl);
    web_enabled_row.append(&web_enabled);
    web_grid.attach(&web_enabled_row, 0, 0, 2, 1);
    let web_preview_enabled_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let web_preview_enabled_lbl = gtk4::Label::new(Some("Enable web preview"));
    web_preview_enabled_lbl.set_xalign(0.0);
    web_preview_enabled_lbl.set_hexpand(true);
    let web_preview_enabled = gtk4::Switch::new();
    web_preview_enabled.set_active(web_cfg.preview_enabled);
    web_preview_enabled_row.append(&web_preview_enabled_lbl);
    web_preview_enabled_row.append(&web_preview_enabled);
    web_grid.attach(&web_preview_enabled_row, 0, 1, 2, 1);
    let web_bind = gtk4::Entry::new();
    web_bind.set_text(&web_cfg.bind);
    web_bind.set_placeholder_text(Some("127.0.0.1"));
    attach_row(&web_grid, 2, "Bind address", &web_bind);
    let web_port = spin_new(
        config::MIN_WEB_PORT as f64,
        config::MAX_WEB_PORT as f64,
        1.0,
        0,
    );
    web_port.set_value(web_cfg.port as f64);
    attach_row(&web_grid, 3, "Port", &web_port);
    let web_url_text = {
        let app = app_rc.borrow();
        match app.web.as_ref() {
            Some(server) => server.local_url(),
            None => {
                if let Some(err) = app.web_error.as_deref() {
                    format!("Unavailable: {err}")
                } else if !app.global.web.enabled {
                    "Web interface disabled".to_string()
                } else {
                    camerino_host::web::url_for(
                        app.global.web.bind_ip(),
                        app.global.web.port.min(u16::MAX as u32) as u16,
                    )
                }
            }
        }
    };
    let web_url_label = gtk4::Label::new(Some(&web_url_text));
    web_url_label.set_xalign(0.0);
    web_url_label.set_hexpand(true);
    web_url_label.set_selectable(true);
    web_url_label.set_wrap(true);
    attach_row(&web_grid, 4, "Address", &web_url_label);
    let web_token_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let web_token_entry = gtk4::Entry::new();
    web_token_entry.set_hexpand(true);
    web_token_entry.set_editable(false);
    match camerino_host::web::ensure_web_token() {
        Ok(token) => web_token_entry.set_text(&token),
        Err(e) => web_token_entry.set_text(&format!("Unavailable: {e}")),
    }
    let web_copy_btn = gtk4::Button::with_label("Copy");
    let web_regen_btn = gtk4::Button::with_label("Regenerate");
    web_token_row.append(&web_token_entry);
    web_token_row.append(&web_copy_btn);
    web_token_row.append(&web_regen_btn);
    attach_row(&web_grid, 5, "Web token", &web_token_row);
    let web_note = gtk4::Label::new(Some(
        "The web interface is served over HTTP. Binding beyond localhost requires the web token for login; use a reverse proxy for TLS. Changes to enabled, bind, port and preview settings apply after restarting Camerino.",
    ));
    web_note.set_xalign(0.0);
    web_note.set_hexpand(true);
    web_note.set_wrap(true);
    web_note.add_css_class("dim-label");
    web_grid.attach(&web_note, 0, 6, 2, 1);
    let web_msg = gtk4::Label::new(None);
    web_msg.set_xalign(0.0);
    web_msg.set_hexpand(true);
    web_msg.set_wrap(true);
    web_msg.add_css_class("dim-label");
    web_grid.attach(&web_msg, 0, 7, 2, 1);
    {
        let web_token_entry = web_token_entry.clone();
        let web_msg = web_msg.clone();
        web_copy_btn.connect_clicked(move |_| {
            let token = web_token_entry.text().to_string();
            if let Some(display) = gtk4::gdk::Display::default() {
                display.clipboard().set_text(&token);
                web_msg.set_text("Token copied to clipboard");
            } else {
                web_msg.set_text("Clipboard is not available");
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let web_token_entry = web_token_entry.clone();
        let web_msg = web_msg.clone();
        web_regen_btn.connect_clicked(move |_| match app_rc.borrow_mut().regenerate_web_token() {
            Ok(token) => {
                web_token_entry.set_text(&token);
                web_msg.set_text("Token regenerated; existing web sessions were signed out");
            }
            Err(e) => web_msg.set_text(&format!("Failed to regenerate token: {e}")),
        });
    }
    content.append(&web_grid);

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

    // Browser (global shared session)
    let browser_title = gtk4::Label::new(Some("Browser"));
    browser_title.add_css_class("heading");
    browser_title.set_xalign(0.0);
    content.append(&browser_title);
    let browser_grid = helper_grid();
    let browser_note = gtk4::Label::new(Some(&format!(
        "Persistent session shared by all Browser Sources and profiles (cookies, storage and cache in {}).",
        config::browser_data_dir().display()
    )));
    browser_note.set_xalign(0.0);
    browser_note.set_hexpand(true);
    browser_note.set_wrap(true);
    browser_note.add_css_class("dim-label");
    browser_grid.attach(&browser_note, 0, 0, 2, 1);
    let clear_browser_btn = gtk4::Button::with_label("Clear browser data…");
    clear_browser_btn.add_css_class("destructive-action");
    clear_browser_btn.set_halign(gtk4::Align::Start);
    browser_grid.attach(&clear_browser_btn, 0, 1, 2, 1);
    let browser_msg = gtk4::Label::new(None);
    browser_msg.set_xalign(0.0);
    browser_msg.set_hexpand(true);
    browser_msg.set_wrap(true);
    browser_msg.add_css_class("dim-label");
    browser_grid.attach(&browser_msg, 0, 2, 2, 1);
    {
        let app_rc = app_rc.clone();
        let window = window.clone();
        let browser_msg = browser_msg.clone();
        clear_browser_btn.connect_clicked(move |_| {
            let dialog = adw::AlertDialog::builder()
                .heading("Clear browser data?")
                .body("Cookies, storage and cache for all Browser Sources will be deleted, and every Browser Source will reload its configured input. This cannot be undone.")
                .build();
            dialog.add_response("cancel", "Cancel");
            dialog.add_response("clear", "Clear");
            dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some("cancel"));
            dialog.set_close_response("cancel");
            let app_rc = app_rc.clone();
            let browser_msg = browser_msg.clone();
            dialog.choose(
                Some(&window),
                None::<&gio::Cancellable>,
                move |choice| {
                    if choice.as_str() != "clear" {
                        return;
                    }
                    let res = app_rc.borrow_mut().engine.start_clear_browser_data();
                    match res {
                        Ok(()) => browser_msg.set_text("Clearing browser data…"),
                        Err(e) => {
                            browser_msg.set_text(&format!("Failed to clear browser data: {e}"));
                        }
                    }
                },
            );
        });
    }
    content.append(&browser_grid);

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
        let web_enabled = web_enabled.clone();
        let web_preview_enabled = web_preview_enabled.clone();
        let web_bind = web_bind.clone();
        let web_port = web_port.clone();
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
            app.global.web.enabled = web_enabled.is_active();
            app.global.web.preview_enabled = web_preview_enabled.is_active();
            app.global.web.bind = web_bind.text().trim().to_string();
            app.global.web.port = web_port.value().round().max(0.0) as u32;
            app.global.web = app.global.web.clamped();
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

fn add_source_dialog_row(label: &str, icon_name: &str) -> gtk4::Button {
    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon = gtk4::Image::from_icon_name(icon_name);
    icon.set_pixel_size(16);
    icon.set_valign(gtk4::Align::Center);
    let text = gtk4::Label::new(Some(label));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    content.append(&icon);
    content.append(&text);
    let btn = gtk4::Button::new();
    btn.set_child(Some(&content));
    btn.add_css_class("flat");
    btn.set_halign(gtk4::Align::Fill);
    btn.set_hexpand(true);
    btn
}

fn add_source_type_icon(idx: usize) -> &'static str {
    let kind = match idx {
        0 => SourceKind::Monitor {
            restore_token: None,
        },
        1 => SourceKind::Window {
            restore_token: None,
        },
        2 => SourceKind::Camera {
            node_id: 0,
            node_name: String::new(),
            format: None,
            controls: BTreeMap::new(),
            background_removal: BackgroundRemovalConfig::default(),
        },
        3 => SourceKind::Image {
            path: String::new(),
        },
        4 => SourceKind::Text {
            text: String::new(),
            font_family: String::new(),
            font_size: 0.0,
            color: String::new(),
            max_width: 0.0,
        },
        5 => SourceKind::SolidColor {
            color: String::new(),
        },
        6 => SourceKind::Media {
            path: String::new(),
            loop_playback: false,
        },
        7 => SourceKind::Browser {
            mode: BrowserMode::Url,
            url: String::new(),
            path: String::new(),
            html: String::new(),
            css: String::new(),
            js: String::new(),
            transparent: false,
            muted: false,
            base_width: 0,
            base_height: 0,
        },
        8 => SourceKind::AudioInput { device: None },
        _ => SourceKind::AudioOutput { device: None },
    };
    source_icon_name(&kind)
}

pub(crate) fn open_add_source_dialog(app_rc: &Rc<RefCell<App>>, overlay: &adw::ToastOverlay) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let window = gtk4::Window::builder()
        .title("Add Source")
        .transient_for(&parent)
        .modal(true)
        .default_width(360)
        .resizable(false)
        .build();
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(14);
    root.set_margin_end(14);
    let heading = gtk4::Label::new(Some("Add new source"));
    heading.set_xalign(0.0);
    heading.add_css_class("heading");
    root.append(&heading);
    let types_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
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
        let btn = add_source_dialog_row(name, add_source_type_icon(idx));
        let app_rc = app_rc.clone();
        let overlay = overlay.clone();
        let window = window.clone();
        btn.connect_clicked(move |_| {
            let res = add_source_by_index(&app_rc, idx);
            window.close();
            if let Err(e) = res {
                toast(&overlay, &e);
            }
        });
        types_box.append(&btn);
    }
    root.append(&types_box);
    root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    let existing_title = gtk4::Label::new(Some("Existing sources"));
    existing_title.set_xalign(0.0);
    existing_title.add_css_class("dim-label");
    existing_title.add_css_class("caption");
    root.append(&existing_title);
    let existing: Vec<(String, String, &'static str)> = {
        let app = app_rc.borrow();
        let scene_id = app.editor_scene_id();
        app.profile
            .sources
            .iter()
            .filter(|s| !app.profile.scene_has_source(&scene_id, &s.id))
            .map(|s| (s.id.clone(), s.name.clone(), source_icon_name(&s.kind)))
            .collect()
    };
    if existing.is_empty() {
        let empty = gtk4::Label::new(Some("No other sources in this profile"));
        empty.set_xalign(0.0);
        empty.add_css_class("dim-label");
        empty.set_margin_top(4);
        empty.set_margin_bottom(4);
        empty.set_margin_start(6);
        root.append(&empty);
    } else {
        let existing_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        for (id, name, icon_name) in existing {
            let btn = add_source_dialog_row(&name, icon_name);
            let app_rc = app_rc.clone();
            let overlay = overlay.clone();
            let window = window.clone();
            btn.connect_clicked(move |_| {
                let res = app_rc
                    .borrow_mut()
                    .add_existing_source_to_preview_scene(&id);
                window.close();
                if let Err(e) = res {
                    toast(&overlay, &e);
                }
            });
            existing_box.append(&btn);
        }
        let scroller = gtk4::ScrolledWindow::new();
        scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
        scroller.set_propagate_natural_height(true);
        scroller.set_max_content_height(260);
        scroller.set_child(Some(&existing_box));
        root.append(&scroller);
    }

    let close = gtk4::Button::with_label("Close");
    close.set_halign(gtk4::Align::End);
    {
        let window = window.clone();
        close.connect_clicked(move |_| window.close());
    }
    root.append(&close);
    window.set_child(Some(&root));
    window.present();
}

fn update_video_filter_placement(
    app: &mut App,
    scene_id: &str,
    source_id: &str,
    edit: impl FnOnce(&mut Vec<VideoFilterConfig>) -> bool,
) -> bool {
    let Some(scene) = app.profile.scene_mut(scene_id) else {
        return false;
    };
    let Some(placement) = scene
        .placements
        .iter_mut()
        .find(|placement| placement.source_id == source_id)
    else {
        return false;
    };
    edit(&mut placement.filters)
}

fn set_video_filter_numeric(filter: &mut VideoFilterConfig, field: usize, value: f32) {
    match filter {
        VideoFilterConfig::ColorCorrection {
            brightness,
            contrast,
            saturation,
            hue,
            gamma,
            ..
        } => match field {
            0 => *brightness = value,
            1 => *contrast = value,
            2 => *saturation = value,
            3 => *hue = value,
            _ => *gamma = value,
        },
        VideoFilterConfig::ChromaKey {
            similarity,
            smoothness,
            spill,
            ..
        } => match field {
            0 => *similarity = value,
            1 => *smoothness = value,
            _ => *spill = value,
        },
        VideoFilterConfig::Blur { radius, .. } => *radius = value,
    }
}

#[allow(clippy::too_many_arguments)]
fn attach_video_filter_slider(
    grid: &gtk4::Grid,
    row: i32,
    label: &str,
    initial: f32,
    min: f64,
    max: f64,
    step: f64,
    digits: u32,
    app_rc: &Rc<RefCell<App>>,
    scene_id: &str,
    source_id: &str,
    idx: usize,
    field: usize,
) {
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_xalign(0.0);
    lbl.add_css_class("dim-label");
    grid.attach(&lbl, 0, row, 1, 1);
    let value = clamped_spin_value(initial, min, max, min);
    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, min, max, step);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_valign(gtk4::Align::Center);
    scale.set_value(value);
    let spin = spin_new(min, max, step, digits);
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
        let scene_id = scene_id.to_string();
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
            let changed =
                update_video_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                    if let Some(filter) = filters.get_mut(idx) {
                        set_video_filter_numeric(filter, field, value);
                        true
                    } else {
                        false
                    }
                });
            if changed {
                let key = format!("video-filter:{scene_id}:{source_id}:{idx}:{field}");
                app.apply_live("Edit Video Filter", Some(&key));
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let scene_id = scene_id.to_string();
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
            let changed =
                update_video_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                    if let Some(filter) = filters.get_mut(idx) {
                        set_video_filter_numeric(filter, field, value);
                        true
                    } else {
                        false
                    }
                });
            if changed {
                let key = format!("video-filter:{scene_id}:{source_id}:{idx}:{field}");
                app.apply_live("Edit Video Filter", Some(&key));
            }
        });
    }
}

fn add_video_filter_to_placement(
    app_rc: &Rc<RefCell<App>>,
    scene_id: &str,
    source_id: &str,
    filter: VideoFilterConfig,
    container: &gtk4::Box,
) {
    let label = format!("Add {}", filter.kind_name());
    {
        let mut app = app_rc.borrow_mut();
        let changed = update_video_filter_placement(&mut app, scene_id, source_id, |filters| {
            filters.push(filter);
            true
        });
        if changed {
            app.apply_live(&label, None);
        }
    }
    rebuild_video_filter_rows(app_rc, container, scene_id, source_id);
}

pub(crate) fn open_video_filters_dialog(app_rc: &Rc<RefCell<App>>, source_id: &str) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let (scene_id, scene_name, source_name) = {
        let app = app_rc.borrow();
        let scene_id = app.editor_scene_id();
        let Some(scene) = app.profile.scene(&scene_id) else {
            return;
        };
        if !scene
            .placements
            .iter()
            .any(|placement| placement.source_id == source_id)
        {
            return;
        }
        let Some(source) = app.profile.source(source_id) else {
            return;
        };
        (scene_id, scene.name.clone(), source.name.clone())
    };
    let window = gtk4::Window::builder()
        .title(format!("Video Filters — {source_name} ({scene_name})"))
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
    let add_btn = gtk4::MenuButton::new();
    add_btn.set_label("Add filter");
    let add_popover = gtk4::Popover::new();
    let add_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    add_box.set_margin_top(6);
    add_box.set_margin_bottom(6);
    add_box.set_margin_start(6);
    add_box.set_margin_end(6);
    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_vexpand(true);
    scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    scroller.set_child(Some(&list_box));
    for (label, filter) in [
        (
            "Color Correction",
            VideoFilterConfig::new_color_correction(),
        ),
        ("Chroma Key", VideoFilterConfig::new_chroma_key()),
        ("Blur", VideoFilterConfig::new_blur()),
    ] {
        let btn = gtk4::Button::with_label(label);
        btn.add_css_class("flat");
        let app_rc = app_rc.clone();
        let add_popover = add_popover.clone();
        let list_box = list_box.clone();
        let scene_id = scene_id.clone();
        let source_id = source_id.to_string();
        btn.connect_clicked(move |_| {
            add_video_filter_to_placement(
                &app_rc,
                &scene_id,
                &source_id,
                filter.clone(),
                &list_box,
            );
            add_popover.popdown();
        });
        add_box.append(&btn);
    }
    add_popover.set_child(Some(&add_box));
    add_btn.set_popover(Some(&add_popover));
    add_row.append(&add_btn);
    root.append(&add_row);
    root.append(&scroller);
    let close = gtk4::Button::with_label("Close");
    close.set_halign(gtk4::Align::End);
    {
        let window = window.clone();
        close.connect_clicked(move |_| window.close());
    }
    root.append(&close);
    window.set_child(Some(&root));
    rebuild_video_filter_rows(app_rc, &list_box, &scene_id, source_id);
    window.present();
}

pub(crate) fn rebuild_video_filter_rows(
    app_rc: &Rc<RefCell<App>>,
    container: &gtk4::Box,
    scene_id: &str,
    source_id: &str,
) {
    clear_box(container);
    let filters = {
        let app = app_rc.borrow();
        app.profile
            .scene(scene_id)
            .and_then(|scene| {
                scene
                    .placements
                    .iter()
                    .find(|placement| placement.source_id == source_id)
            })
            .map(|placement| placement.filters.clone())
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
        up.set_tooltip_text(Some("Move filter earlier"));
        down.set_tooltip_text(Some("Move filter later"));
        remove.set_tooltip_text(Some("Remove filter"));
        up.set_sensitive(idx > 0);
        down.set_sensitive(idx + 1 < filters.len());
        header.append(&title);
        header.append(&up);
        header.append(&down);
        header.append(&remove);
        vbox.append(&header);

        let en_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let en_lbl = gtk4::Label::new(Some("Enabled"));
        en_lbl.set_xalign(0.0);
        en_lbl.set_hexpand(true);
        let en_switch = gtk4::Switch::new();
        en_switch.set_active(filter.is_enabled());
        en_row.append(&en_lbl);
        en_row.append(&en_switch);
        vbox.append(&en_row);
        {
            let app_rc = app_rc.clone();
            let scene_id = scene_id.to_string();
            let source_id = source_id.to_string();
            en_switch.connect_state_set(move |_, active| {
                let mut app = app_rc.borrow_mut();
                let changed =
                    update_video_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                        if let Some(filter) = filters.get_mut(idx) {
                            filter.set_enabled(active);
                            true
                        } else {
                            false
                        }
                    });
                if changed {
                    app.apply_live("Toggle Video Filter", None);
                }
                glib::Propagation::Proceed
            });
        }

        match filter {
            VideoFilterConfig::ColorCorrection {
                brightness,
                contrast,
                saturation,
                hue,
                gamma,
                ..
            } => {
                let grid = helper_grid();
                attach_video_filter_slider(
                    &grid,
                    0,
                    "Brightness",
                    *brightness,
                    -100.0,
                    100.0,
                    1.0,
                    1,
                    app_rc,
                    scene_id,
                    source_id,
                    idx,
                    0,
                );
                attach_video_filter_slider(
                    &grid, 1, "Contrast", *contrast, -100.0, 100.0, 1.0, 1, app_rc, scene_id,
                    source_id, idx, 1,
                );
                attach_video_filter_slider(
                    &grid,
                    2,
                    "Saturation",
                    *saturation,
                    0.0,
                    200.0,
                    1.0,
                    1,
                    app_rc,
                    scene_id,
                    source_id,
                    idx,
                    2,
                );
                attach_video_filter_slider(
                    &grid, 3, "Hue", *hue, -180.0, 180.0, 1.0, 1, app_rc, scene_id, source_id, idx,
                    3,
                );
                attach_video_filter_slider(
                    &grid, 4, "Gamma", *gamma, 0.1, 3.0, 0.05, 2, app_rc, scene_id, source_id, idx,
                    4,
                );
                vbox.append(&grid);
            }
            VideoFilterConfig::ChromaKey {
                color,
                similarity,
                smoothness,
                spill,
                ..
            } => {
                let grid = helper_grid();
                let color_lbl = gtk4::Label::new(Some("Key color"));
                color_lbl.set_xalign(0.0);
                color_lbl.add_css_class("dim-label");
                grid.attach(&color_lbl, 0, 0, 1, 1);
                let color_field = color_picker_field_rgb(color, "Key color", true, app_rc, {
                    let scene_id = scene_id.to_string();
                    let source_id = source_id.to_string();
                    move |app, new_color, discrete| {
                        let changed =
                            update_video_filter_placement(app, &scene_id, &source_id, |filters| {
                                if let Some(VideoFilterConfig::ChromaKey { color, .. }) =
                                    filters.get_mut(idx)
                                {
                                    *color = new_color.to_string();
                                    true
                                } else {
                                    false
                                }
                            });
                        if changed {
                            let label = "Change Chroma Key Color";
                            if discrete {
                                app.apply_live(label, None);
                            } else {
                                let key =
                                    format!("video-filter-color:{scene_id}:{source_id}:{idx}");
                                app.apply_live(label, Some(&key));
                            }
                        }
                    }
                });
                color_field.set_hexpand(true);
                grid.attach(&color_field, 1, 0, 2, 1);
                attach_video_filter_slider(
                    &grid,
                    1,
                    "Similarity",
                    *similarity,
                    0.0,
                    100.0,
                    1.0,
                    1,
                    app_rc,
                    scene_id,
                    source_id,
                    idx,
                    0,
                );
                attach_video_filter_slider(
                    &grid,
                    2,
                    "Smoothness",
                    *smoothness,
                    0.0,
                    100.0,
                    1.0,
                    1,
                    app_rc,
                    scene_id,
                    source_id,
                    idx,
                    1,
                );
                attach_video_filter_slider(
                    &grid,
                    3,
                    "Spill suppression",
                    *spill,
                    0.0,
                    100.0,
                    1.0,
                    1,
                    app_rc,
                    scene_id,
                    source_id,
                    idx,
                    2,
                );
                vbox.append(&grid);
            }
            VideoFilterConfig::Blur { radius, .. } => {
                let grid = helper_grid();
                attach_video_filter_slider(
                    &grid, 0, "Radius", *radius, 0.0, 200.0, 0.5, 1, app_rc, scene_id, source_id,
                    idx, 0,
                );
                vbox.append(&grid);
            }
        }

        {
            let app_rc = app_rc.clone();
            let scene_id = scene_id.to_string();
            let source_id = source_id.to_string();
            let container = container.clone();
            up.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    let changed =
                        update_video_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                            if idx > 0 && idx < filters.len() {
                                filters.swap(idx, idx - 1);
                                true
                            } else {
                                false
                            }
                        });
                    if changed {
                        app.apply_live("Reorder Video Filter", None);
                    }
                }
                rebuild_video_filter_rows(&app_rc, &container, &scene_id, &source_id);
            });
        }
        {
            let app_rc = app_rc.clone();
            let scene_id = scene_id.to_string();
            let source_id = source_id.to_string();
            let container = container.clone();
            down.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    let changed =
                        update_video_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                            if idx + 1 < filters.len() {
                                filters.swap(idx, idx + 1);
                                true
                            } else {
                                false
                            }
                        });
                    if changed {
                        app.apply_live("Reorder Video Filter", None);
                    }
                }
                rebuild_video_filter_rows(&app_rc, &container, &scene_id, &source_id);
            });
        }
        {
            let app_rc = app_rc.clone();
            let scene_id = scene_id.to_string();
            let source_id = source_id.to_string();
            let container = container.clone();
            remove.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    let changed =
                        update_video_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                            if idx < filters.len() {
                                filters.remove(idx);
                                true
                            } else {
                                false
                            }
                        });
                    if changed {
                        app.apply_live("Remove Video Filter", None);
                    }
                }
                rebuild_video_filter_rows(&app_rc, &container, &scene_id, &source_id);
            });
        }
        frame.set_child(Some(&vbox));
        container.append(&frame);
    }
}

fn update_backdrop_filter_placement(
    app: &mut App,
    scene_id: &str,
    source_id: &str,
    edit: impl FnOnce(&mut Vec<BackdropFilterConfig>) -> bool,
) -> bool {
    let Some(scene) = app.profile.scene_mut(scene_id) else {
        return false;
    };
    let Some(placement) = scene
        .placements
        .iter_mut()
        .find(|placement| placement.source_id == source_id)
    else {
        return false;
    };
    edit(&mut placement.backdrop_filters)
}

fn set_backdrop_filter_numeric(filter: &mut BackdropFilterConfig, field: usize, value: f32) {
    match filter {
        BackdropFilterConfig::ColorCorrection {
            brightness,
            contrast,
            saturation,
            hue,
            gamma,
            ..
        } => match field {
            0 => *brightness = value,
            1 => *contrast = value,
            2 => *saturation = value,
            3 => *hue = value,
            _ => *gamma = value,
        },
        BackdropFilterConfig::Blur { radius, .. } => *radius = value,
    }
}

#[allow(clippy::too_many_arguments)]
fn attach_backdrop_filter_slider(
    grid: &gtk4::Grid,
    row: i32,
    label: &str,
    initial: f32,
    min: f64,
    max: f64,
    step: f64,
    digits: u32,
    app_rc: &Rc<RefCell<App>>,
    scene_id: &str,
    source_id: &str,
    idx: usize,
    field: usize,
) {
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_xalign(0.0);
    lbl.add_css_class("dim-label");
    grid.attach(&lbl, 0, row, 1, 1);
    let value = clamped_spin_value(initial, min, max, min);
    let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, min, max, step);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_valign(gtk4::Align::Center);
    scale.set_value(value);
    let spin = spin_new(min, max, step, digits);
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
        let scene_id = scene_id.to_string();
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
            let changed =
                update_backdrop_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                    if let Some(filter) = filters.get_mut(idx) {
                        set_backdrop_filter_numeric(filter, field, value);
                        true
                    } else {
                        false
                    }
                });
            if changed {
                let key = format!("backdrop-filter:{scene_id}:{source_id}:{idx}:{field}");
                app.apply_live("Edit Backdrop Filter", Some(&key));
            }
        });
    }
    {
        let app_rc = app_rc.clone();
        let scene_id = scene_id.to_string();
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
            let changed =
                update_backdrop_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                    if let Some(filter) = filters.get_mut(idx) {
                        set_backdrop_filter_numeric(filter, field, value);
                        true
                    } else {
                        false
                    }
                });
            if changed {
                let key = format!("backdrop-filter:{scene_id}:{source_id}:{idx}:{field}");
                app.apply_live("Edit Backdrop Filter", Some(&key));
            }
        });
    }
}

fn add_backdrop_filter_to_placement(
    app_rc: &Rc<RefCell<App>>,
    scene_id: &str,
    source_id: &str,
    filter: BackdropFilterConfig,
    container: &gtk4::Box,
) {
    let label = format!("Add Backdrop {}", filter.kind_name());
    {
        let mut app = app_rc.borrow_mut();
        let changed = update_backdrop_filter_placement(&mut app, scene_id, source_id, |filters| {
            filters.push(filter);
            true
        });
        if changed {
            app.apply_live(&label, None);
        }
    }
    rebuild_backdrop_filter_rows(app_rc, container, scene_id, source_id);
}

pub(crate) fn open_backdrop_filters_dialog(app_rc: &Rc<RefCell<App>>, source_id: &str) {
    let Some(parent) = parent_window(app_rc) else {
        return;
    };
    let (scene_id, scene_name, source_name) = {
        let app = app_rc.borrow();
        let scene_id = app.editor_scene_id();
        let Some(scene) = app.profile.scene(&scene_id) else {
            return;
        };
        if !scene
            .placements
            .iter()
            .any(|placement| placement.source_id == source_id)
        {
            return;
        }
        let Some(source) = app.profile.source(source_id) else {
            return;
        };
        (scene_id, scene.name.clone(), source.name.clone())
    };
    let window = gtk4::Window::builder()
        .title(format!("Backdrop Filters — {source_name} ({scene_name})"))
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
    let add_btn = gtk4::MenuButton::new();
    add_btn.set_label("Add filter");
    let add_popover = gtk4::Popover::new();
    let add_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    add_box.set_margin_top(6);
    add_box.set_margin_bottom(6);
    add_box.set_margin_start(6);
    add_box.set_margin_end(6);
    let scroller = gtk4::ScrolledWindow::new();
    scroller.set_vexpand(true);
    scroller.set_policy(gtk4::PolicyType::Never, gtk4::PolicyType::Automatic);
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    scroller.set_child(Some(&list_box));
    for (label, filter) in [
        (
            "Color Correction",
            BackdropFilterConfig::new_color_correction(),
        ),
        ("Blur", BackdropFilterConfig::new_blur()),
    ] {
        let btn = gtk4::Button::with_label(label);
        btn.add_css_class("flat");
        let app_rc = app_rc.clone();
        let add_popover = add_popover.clone();
        let list_box = list_box.clone();
        let scene_id = scene_id.clone();
        let source_id = source_id.to_string();
        btn.connect_clicked(move |_| {
            add_backdrop_filter_to_placement(
                &app_rc,
                &scene_id,
                &source_id,
                filter.clone(),
                &list_box,
            );
            add_popover.popdown();
        });
        add_box.append(&btn);
    }
    add_popover.set_child(Some(&add_box));
    add_btn.set_popover(Some(&add_popover));
    add_row.append(&add_btn);
    root.append(&add_row);
    root.append(&scroller);
    let close = gtk4::Button::with_label("Close");
    close.set_halign(gtk4::Align::End);
    {
        let window = window.clone();
        close.connect_clicked(move |_| window.close());
    }
    root.append(&close);
    window.set_child(Some(&root));
    rebuild_backdrop_filter_rows(app_rc, &list_box, &scene_id, source_id);
    window.present();
}

pub(crate) fn rebuild_backdrop_filter_rows(
    app_rc: &Rc<RefCell<App>>,
    container: &gtk4::Box,
    scene_id: &str,
    source_id: &str,
) {
    clear_box(container);
    let filters = {
        let app = app_rc.borrow();
        app.profile
            .scene(scene_id)
            .and_then(|scene| {
                scene
                    .placements
                    .iter()
                    .find(|placement| placement.source_id == source_id)
            })
            .map(|placement| placement.backdrop_filters.clone())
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
        up.set_tooltip_text(Some("Move filter earlier"));
        down.set_tooltip_text(Some("Move filter later"));
        remove.set_tooltip_text(Some("Remove filter"));
        up.set_sensitive(idx > 0);
        down.set_sensitive(idx + 1 < filters.len());
        header.append(&title);
        header.append(&up);
        header.append(&down);
        header.append(&remove);
        vbox.append(&header);

        let en_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let en_lbl = gtk4::Label::new(Some("Enabled"));
        en_lbl.set_xalign(0.0);
        en_lbl.set_hexpand(true);
        let en_switch = gtk4::Switch::new();
        en_switch.set_active(filter.is_enabled());
        en_row.append(&en_lbl);
        en_row.append(&en_switch);
        vbox.append(&en_row);
        {
            let app_rc = app_rc.clone();
            let scene_id = scene_id.to_string();
            let source_id = source_id.to_string();
            en_switch.connect_state_set(move |_, active| {
                let mut app = app_rc.borrow_mut();
                let changed =
                    update_backdrop_filter_placement(&mut app, &scene_id, &source_id, |filters| {
                        if let Some(filter) = filters.get_mut(idx) {
                            filter.set_enabled(active);
                            true
                        } else {
                            false
                        }
                    });
                if changed {
                    app.apply_live("Toggle Backdrop Filter", None);
                }
                glib::Propagation::Proceed
            });
        }

        match filter {
            BackdropFilterConfig::ColorCorrection {
                brightness,
                contrast,
                saturation,
                hue,
                gamma,
                ..
            } => {
                let grid = helper_grid();
                attach_backdrop_filter_slider(
                    &grid,
                    0,
                    "Brightness",
                    *brightness,
                    -100.0,
                    100.0,
                    1.0,
                    1,
                    app_rc,
                    scene_id,
                    source_id,
                    idx,
                    0,
                );
                attach_backdrop_filter_slider(
                    &grid, 1, "Contrast", *contrast, -100.0, 100.0, 1.0, 1, app_rc, scene_id,
                    source_id, idx, 1,
                );
                attach_backdrop_filter_slider(
                    &grid,
                    2,
                    "Saturation",
                    *saturation,
                    0.0,
                    200.0,
                    1.0,
                    1,
                    app_rc,
                    scene_id,
                    source_id,
                    idx,
                    2,
                );
                attach_backdrop_filter_slider(
                    &grid, 3, "Hue", *hue, -180.0, 180.0, 1.0, 1, app_rc, scene_id, source_id, idx,
                    3,
                );
                attach_backdrop_filter_slider(
                    &grid, 4, "Gamma", *gamma, 0.1, 3.0, 0.05, 2, app_rc, scene_id, source_id, idx,
                    4,
                );
                vbox.append(&grid);
            }
            BackdropFilterConfig::Blur { radius, .. } => {
                let grid = helper_grid();
                attach_backdrop_filter_slider(
                    &grid, 0, "Radius", *radius, 0.0, 200.0, 0.5, 1, app_rc, scene_id, source_id,
                    idx, 0,
                );
                vbox.append(&grid);
            }
        }

        {
            let app_rc = app_rc.clone();
            let scene_id = scene_id.to_string();
            let source_id = source_id.to_string();
            let container = container.clone();
            up.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    let changed = update_backdrop_filter_placement(
                        &mut app,
                        &scene_id,
                        &source_id,
                        |filters| {
                            if idx > 0 && idx < filters.len() {
                                filters.swap(idx, idx - 1);
                                true
                            } else {
                                false
                            }
                        },
                    );
                    if changed {
                        app.apply_live("Reorder Backdrop Filter", None);
                    }
                }
                rebuild_backdrop_filter_rows(&app_rc, &container, &scene_id, &source_id);
            });
        }
        {
            let app_rc = app_rc.clone();
            let scene_id = scene_id.to_string();
            let source_id = source_id.to_string();
            let container = container.clone();
            down.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    let changed = update_backdrop_filter_placement(
                        &mut app,
                        &scene_id,
                        &source_id,
                        |filters| {
                            if idx + 1 < filters.len() {
                                filters.swap(idx, idx + 1);
                                true
                            } else {
                                false
                            }
                        },
                    );
                    if changed {
                        app.apply_live("Reorder Backdrop Filter", None);
                    }
                }
                rebuild_backdrop_filter_rows(&app_rc, &container, &scene_id, &source_id);
            });
        }
        {
            let app_rc = app_rc.clone();
            let scene_id = scene_id.to_string();
            let source_id = source_id.to_string();
            let container = container.clone();
            remove.connect_clicked(move |_| {
                {
                    let mut app = app_rc.borrow_mut();
                    let changed = update_backdrop_filter_placement(
                        &mut app,
                        &scene_id,
                        &source_id,
                        |filters| {
                            if idx < filters.len() {
                                filters.remove(idx);
                                true
                            } else {
                                false
                            }
                        },
                    );
                    if changed {
                        app.apply_live("Remove Backdrop Filter", None);
                    }
                }
                rebuild_backdrop_filter_rows(&app_rc, &container, &scene_id, &source_id);
            });
        }
        frame.set_child(Some(&vbox));
        container.append(&frame);
    }
}
