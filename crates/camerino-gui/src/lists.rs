use super::*;

pub(crate) fn source_icon_name(kind: &SourceKind) -> &'static str {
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

pub(crate) fn rebuild_lists(ui: &Ui, app_rc: &Rc<RefCell<App>>) {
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
            // Leave room for the overlay scrollbar so the lock/eye/speaker buttons stay clear.
            row_box.set_margin_end(20);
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

fn set_mixer_mute_state(button: &gtk4::ToggleButton, muted: bool) {
    button.set_active(muted);
    button.set_icon_name(if muted {
        "audio-volume-muted-symbolic"
    } else {
        "audio-volume-high-symbolic"
    });
    button.set_tooltip_text(Some(if muted { "Unmute" } else { "Mute" }));
}

fn set_mixer_monitor_state(button: &gtk4::ToggleButton, monitoring: bool) {
    button.set_active(monitoring);
    button.set_icon_name("audio-headphones-symbolic");
    button.set_tooltip_text(Some(if monitoring {
        "Disable monitoring"
    } else {
        "Enable monitoring"
    }));
}

pub(crate) fn rebuild_mixer(ui: &Ui, app_rc: &Rc<RefCell<App>>) {
    clear_box(&ui.mixer_box);
    clear_box(&ui.mixer_master_box);
    let (channels, master_volume, master_muted, channel_states, has_browser_source) = {
        let app = app_rc.borrow();
        let channels = app.profile.audio_channels.clone();
        let has_browser_source = app
            .profile
            .sources
            .iter()
            .any(|source| matches!(source.kind, SourceKind::Browser { .. }));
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
            has_browser_source,
        )
    };
    let mut vus: HashMap<String, Rc<Cell<f32>>> = HashMap::new();

    for ch in &channels {
        if ch.kind == AudioChannelKind::Browser && !has_browser_source {
            continue;
        }
        let id = ch.id.clone();
        let strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        strip.set_hexpand(true);
        // Leave room for the overlay scrollbar so the mixer buttons stay clear.
        strip.set_margin_end(20);
        let name_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        name_box.set_size_request(130, -1);
        name_box.set_valign(gtk4::Align::Center);
        let name = gtk4::Label::new(Some(&ch.name));
        name.set_xalign(0.0);
        name.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        name.add_css_class("heading");
        name_box.append(&name);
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
            name_box.append(&inactive);
        }
        if is_device_source && !device_status.is_empty() && device_status != "Capturing" {
            let status_label = gtk4::Label::new(Some(&device_status));
            status_label.set_xalign(0.0);
            status_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            status_label.set_tooltip_text(Some(&device_status));
            status_label.add_css_class("field-error");
            status_label.add_css_class("caption");
            name_box.append(&status_label);
        }
        strip.append(&name_box);

        let level = Rc::new(Cell::new(0.0f32));
        vus.insert(id.clone(), level.clone());
        let vu = build_vu_meter(level.clone());
        vu.set_hexpand(false);
        vu.set_size_request(70, -1);
        vu.set_valign(gtk4::Align::Center);
        strip.append(&vu);

        let volume = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 0.01);
        volume.set_draw_value(false);
        volume.set_value(ch.volume as f64);
        volume.set_hexpand(true);
        volume.set_valign(gtk4::Align::Center);
        strip.append(&volume);

        let mute = gtk4::ToggleButton::new();
        mute.add_css_class("mixer-row-button");
        mute.set_valign(gtk4::Align::Center);
        mute.update_property(&[gtk4::accessible::Property::Label("Mute channel")]);
        set_mixer_mute_state(&mute, ch.muted);
        let monitor = gtk4::ToggleButton::new();
        monitor.add_css_class("mixer-row-button");
        monitor.set_valign(gtk4::Align::Center);
        monitor.update_property(&[gtk4::accessible::Property::Label("Monitor channel")]);
        set_mixer_monitor_state(&monitor, ch.monitor);
        let filters = gtk4::Button::from_icon_name("emblem-system-symbolic");
        filters.add_css_class("mixer-row-button");
        filters.set_valign(gtk4::Align::Center);
        filters.set_tooltip_text(Some("Open audio filters"));
        filters.update_property(&[gtk4::accessible::Property::Label("Audio filters")]);
        strip.append(&mute);
        strip.append(&monitor);
        strip.append(&filters);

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
                set_mixer_mute_state(b, b.is_active());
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
                set_mixer_monitor_state(b, b.is_active());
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

    // Master row (pinned at the bottom of the mixer column)
    let strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    strip.set_hexpand(true);
    // Match the channel rows' scrollbar margin so the Mute buttons line up.
    strip.set_margin_end(20);
    let name_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    name_box.set_size_request(130, -1);
    name_box.set_valign(gtk4::Align::Center);
    let name = gtk4::Label::new(Some("Master"));
    name.set_xalign(0.0);
    name.add_css_class("heading");
    name_box.append(&name);
    strip.append(&name_box);
    let level = Rc::new(Cell::new(0.0f32));
    vus.insert("__master__".to_string(), level.clone());
    let vu = build_vu_meter(level.clone());
    vu.set_hexpand(false);
    vu.set_size_request(70, -1);
    vu.set_valign(gtk4::Align::Center);
    strip.append(&vu);
    let volume = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 0.01);
    volume.set_draw_value(false);
    volume.set_value(master_volume as f64);
    volume.set_hexpand(true);
    volume.set_valign(gtk4::Align::Center);
    strip.append(&volume);
    let mute = gtk4::ToggleButton::new();
    mute.add_css_class("mixer-row-button");
    mute.set_valign(gtk4::Align::Center);
    mute.update_property(&[gtk4::accessible::Property::Label("Mute master")]);
    set_mixer_mute_state(&mute, master_muted);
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
            set_mixer_mute_state(b, b.is_active());
            let mut app = app_rc.borrow_mut();
            app.profile.master_muted = b.is_active();
            app.apply_live("Toggle Master Mute", None);
        });
    }
    ui.mixer_master_box.append(&strip);
    *ui.mixer_vus.borrow_mut() = vus;
}

pub(crate) fn build_vu_meter(level: Rc<Cell<f32>>) -> gtk4::DrawingArea {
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
