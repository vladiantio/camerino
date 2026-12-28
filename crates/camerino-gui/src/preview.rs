use super::*;

pub(crate) fn monitor_refresh_rate_mhz(window: &impl IsA<gtk4::Window>) -> i32 {
    let window = window.upcast_ref::<gtk4::Window>();
    let display = gtk4::prelude::WidgetExt::display(window);
    window
        .native()
        .and_then(|native| native.surface())
        .and_then(|surface| display.monitor_at_surface(&surface))
        .map(|monitor| monitor.refresh_rate())
        .unwrap_or(0)
}

pub(crate) fn max_configurable_preview_fps(monitor_refresh_mhz: i32) -> u32 {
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

pub(crate) struct DmabufRelease {
    fd: i32,
    released: Arc<AtomicBool>,
    closed: AtomicBool,
}

impl DmabufRelease {
    pub(crate) fn release(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) && self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
        }
        self.released.store(true, Ordering::Release);
    }
}

pub(crate) fn present_dmabuf_picture(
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

pub(crate) fn set_memory_picture(picture: &gtk4::Picture, data: Vec<u8>, w: u32, h: u32) {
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
        if d.active || d.dragging || d.mode != DragMode::None || d.hover_handle.is_some() {
            d.active = false;
            d.dragging = false;
            d.mode = DragMode::None;
            d.source_id = None;
            d.last_shift = false;
            d.guides = camerino_model::snapping::SnapGuides::default();
            d.hover_handle = None;
            d.cursor = None;
            ui.editor_overlay.set_cursor_from_name(None);
        }
    }
    if preview_enabled != ui.last_preview_enabled {
        ui.last_preview_enabled = preview_enabled;
        apply_preview_enabled_ui(&ui, preview_enabled);
        ui.syncing_preview_toggle.set(true);
        update_preview_toggle(&ui.preview_toggle, preview_enabled);
        ui.syncing_preview_toggle.set(false);
        {
            let mut d = ui.drag_state.borrow_mut();
            d.hover_handle = None;
            d.cursor = None;
        }
        ui.editor_overlay.set_cursor_from_name(None);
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
    ui.stinger_button
        .set_visible(matches!(sel_id, "stinger" | "random"));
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
            let lv = if id == "__output__" {
                peaks.output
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

pub(crate) fn redraw_mixer_vus(ui: &Ui) {
    // Find DrawingAreas inside channel blocks and the pinned Output block.
    for container in [&ui.mixer_box, &ui.mixer_output_box] {
        let mut child = container.first_child();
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
}
