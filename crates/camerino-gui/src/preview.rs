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

pub(crate) fn preview_period(configured_fps: u32) -> Duration {
    Duration::from_secs_f64(1.0 / configured_fps.max(1) as f64)
}

fn preview_period_us(fps: u32, refresh_interval_us: u64) -> f64 {
    (preview_period(fps).as_secs_f64() * 1_000_000.0).max(refresh_interval_us as f64)
}

fn advance_deadline(
    previous_deadline_us: f64,
    presentation_us: u64,
    last_presentation_us: Option<u64>,
    period_us: f64,
    refresh_interval_us: f64,
) -> f64 {
    if last_presentation_us.is_none() {
        return presentation_us as f64 + period_us - refresh_interval_us + 5_000.0;
    }
    previous_deadline_us + period_us
}

fn mono_us() -> u64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1_000
}

struct AwaitingPresentation {
    threshold_us: u64,
    requested_deadline_us: f64,
}

struct PreviewSched {
    next_render_us: Option<f64>,
    render_ready: bool,
    next_submit_us: Option<f64>,
    awaiting: Option<AwaitingPresentation>,
    last_presentation_us: Option<u64>,
    pending_tick: Option<gtk4::TickCallbackId>,
    deadline_source: Option<glib::SourceId>,
    in_transition: bool,
}

impl PreviewSched {
    const fn new() -> Self {
        Self {
            next_render_us: None,
            render_ready: false,
            next_submit_us: None,
            awaiting: None,
            last_presentation_us: None,
            pending_tick: None,
            deadline_source: None,
            in_transition: false,
        }
    }
}

thread_local! {
    static PREVIEW_SCHED: RefCell<PreviewSched> =
        const { RefCell::new(PreviewSched::new()) };
}

fn cancel_deadline_source(state: &mut PreviewSched) {
    if let Some(source) = state.deadline_source.take() {
        source.remove();
    }
}

fn reset_steady_preview() {
    let (pending, deadline) = PREVIEW_SCHED.with(|cell| {
        let mut state = cell.borrow_mut();
        let old = std::mem::replace(&mut *state, PreviewSched::new());
        (old.pending_tick, old.deadline_source)
    });
    if let Some(id) = pending {
        id.remove();
    }
    if let Some(source) = deadline {
        source.remove();
    }
}

fn resolve_awaiting_presentation(
    state: &mut PreviewSched,
    window: &adw::ApplicationWindow,
    period_us: f64,
    refresh_interval_us: u64,
) {
    let Some(awaiting) = state.awaiting.as_ref() else {
        return;
    };
    let Some(clock) = window.frame_clock() else {
        return;
    };
    let counter = clock.frame_counter().max(0);
    let max_back = counter.min(32);
    let mut earliest: Option<u64> = None;
    for back in 0..=max_back {
        let Some(timings) = clock.timings(counter - back) else {
            continue;
        };
        if !timings.is_complete() || timings.result() != gtk4::gdk::FrameResult::Presented {
            continue;
        }
        let presentation_time = timings.presentation_time();
        if presentation_time <= 0 {
            continue;
        }
        let presentation_time = presentation_time as u64;
        if presentation_time >= awaiting.threshold_us
            && presentation_time < awaiting.threshold_us + 200_000
        {
            earliest = Some(earliest.map_or(presentation_time, |old| old.min(presentation_time)));
        }
    }
    let Some(presentation_time) = earliest else {
        return;
    };
    let next_submit = advance_deadline(
        awaiting.requested_deadline_us,
        presentation_time,
        state.last_presentation_us,
        period_us,
        refresh_interval_us as f64,
    );
    state.last_presentation_us = Some(presentation_time);
    state.next_submit_us = Some(next_submit);
    state.awaiting = None;
    cancel_deadline_source(state);
}

fn request_presentation_tick(app_rc: &Rc<RefCell<App>>, period_us: f64, deadline_us: Option<f64>) {
    let Some(window) = UI.with(|cell| cell.borrow().as_ref().map(|ui| ui.window.clone())) else {
        return;
    };
    let app_rc_tick = app_rc.clone();
    let id = window.add_tick_callback(move |_widget, _clock| {
        PREVIEW_SCHED.with(|cell| {
            cell.borrow_mut().pending_tick = None;
        });
        let (active, transition) = {
            let app = app_rc_tick.borrow();
            (
                !app.quitting && app.window_visible && app.global.preview.enabled,
                app.engine.transition_active(),
            )
        };
        if !active || transition {
            return glib::ControlFlow::Break;
        }
        let presented = present_pending_previews(&app_rc_tick);
        let after = mono_us();
        PREVIEW_SCHED.with(|cell| {
            let mut state = cell.borrow_mut();
            if presented {
                state.awaiting = Some(AwaitingPresentation {
                    threshold_us: after,
                    requested_deadline_us: deadline_us.unwrap_or(after as f64),
                });
                let guard_us = 16_000f64.min(period_us * 0.25);
                state.next_render_us = Some(after as f64 + guard_us);
            } else {
                state.awaiting = None;
                state.render_ready = false;
                state.last_presentation_us = None;
                state.next_submit_us = None;
                state.next_render_us = Some(after as f64 + period_us);
            }
        });
        glib::ControlFlow::Break
    });
    PREVIEW_SCHED.with(|cell| {
        cell.borrow_mut().pending_tick = Some(id);
    });
}

fn schedule_deadline_wakeup(app_rc: &Rc<RefCell<App>>, deadline_us: f64) {
    let has_source = PREVIEW_SCHED.with(|cell| cell.borrow().deadline_source.is_some());
    if has_source {
        return;
    }
    let now_us = mono_us() as f64;
    let delay_us = (deadline_us - now_us).max(0.0);
    let delay_ms = (delay_us / 1000.0).ceil().max(1.0) as u64;
    let app_rc_timer = app_rc.clone();
    let source = glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
        PREVIEW_SCHED.with(|cell| {
            cell.borrow_mut().deadline_source = None;
        });
        sync_preview_frame_clock(&app_rc_timer);
    });
    PREVIEW_SCHED.with(|cell| {
        cell.borrow_mut().deadline_source = Some(source);
    });
}

fn ensure_transition_preview_tick(app_rc: &Rc<RefCell<App>>) {
    UI.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(ui) = cell.as_mut() else {
            return;
        };
        if ui.preview_tick_id.is_some() {
            return;
        }
        let app_rc_tick = app_rc.clone();
        let id = ui.window.add_tick_callback(move |_widget, _clock| {
            let active = {
                let app = app_rc_tick.borrow();
                !app.quitting
                    && app.window_visible
                    && app.global.preview.enabled
                    && app.engine.transition_active()
            };
            if active {
                tick_preview(&app_rc_tick, true);
            }
            glib::ControlFlow::Continue
        });
        ui.preview_tick_id = Some(id);
    });
}

/// Steady-state Preview and Program frames are rendered ahead of their
/// presentation deadline and then published from a lightweight one-shot
/// frame-clock tick, so composition and DMA-BUF export never consume the
/// commit budget of the refresh they are meant for. The deadline grid advances
/// by the configured period and shifts only after a late presentation, while
/// Transitions present immediately on every compositor frame.
pub fn sync_preview_frame_clock(app_rc: &Rc<RefCell<App>>) {
    let (desired, transition, fps) = {
        let app = app_rc.borrow();
        (
            !app.quitting && app.window_visible && app.global.preview.enabled,
            app.engine.transition_active(),
            app.global.preview.clamped().fps,
        )
    };
    if let Ok(mut app) = app_rc.try_borrow_mut() {
        app.engine.set_preview_active(desired);
    }
    if !desired {
        reset_steady_preview();
        UI.with(|cell| {
            if let Some(ui) = cell.borrow_mut().as_mut() {
                if let Some(id) = ui.preview_tick_id.take() {
                    id.remove();
                }
                ui.pending_preview_texture = None;
                ui.pending_program_texture = None;
                ui.preview_busy_retry = false;
                ui.program_busy_retry = false;
            }
        });
        return;
    }
    if transition {
        let (pending, deadline) = PREVIEW_SCHED.with(|cell| {
            let mut state = cell.borrow_mut();
            cancel_deadline_source(&mut state);
            state.next_render_us = None;
            state.render_ready = false;
            state.next_submit_us = None;
            state.awaiting = None;
            state.last_presentation_us = None;
            state.in_transition = true;
            (state.pending_tick.take(), None::<glib::SourceId>)
        });
        if let Some(id) = pending {
            id.remove();
        }
        if let Some(source) = deadline {
            source.remove();
        }
        UI.with(|cell| {
            if let Some(ui) = cell.borrow_mut().as_mut() {
                ui.pending_preview_texture = None;
                ui.pending_program_texture = None;
            }
        });
        ensure_transition_preview_tick(app_rc);
        return;
    }
    PREVIEW_SCHED.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.in_transition {
            state.in_transition = false;
            state.next_render_us = None;
            state.render_ready = false;
            state.next_submit_us = None;
            state.awaiting = None;
            state.last_presentation_us = None;
            cancel_deadline_source(&mut state);
        }
    });
    UI.with(|cell| {
        if let Some(ui) = cell.borrow_mut().as_mut() {
            if let Some(id) = ui.preview_tick_id.take() {
                id.remove();
            }
        }
    });
    let Some(window) = UI.with(|cell| cell.borrow().as_ref().map(|ui| ui.window.clone())) else {
        return;
    };
    let clock = window.frame_clock();
    let refresh_interval_us = clock
        .as_ref()
        .map(|c| c.refresh_info(0).0)
        .filter(|&v| v > 0)
        .unwrap_or(16_667) as u64;
    let period_us = preview_period_us(fps, refresh_interval_us);
    let now_us = mono_us();
    PREVIEW_SCHED.with(|cell| {
        let mut state = cell.borrow_mut();
        resolve_awaiting_presentation(&mut state, &window, period_us, refresh_interval_us);
        if let Some(awaiting) = state.awaiting.as_ref() {
            if now_us > awaiting.threshold_us + 200_000 {
                state.awaiting = None;
                state.last_presentation_us = None;
                state.next_submit_us = None;
                state.next_render_us = Some(now_us as f64);
            }
        }
        if state.next_render_us.is_none()
            && !state.render_ready
            && state.next_submit_us.is_none()
            && state.awaiting.is_none()
            && !state.in_transition
        {
            state.next_render_us = Some(now_us as f64);
        }
    });

    let render_due = PREVIEW_SCHED.with(|cell| {
        let state = cell.borrow();
        !state.render_ready
            && state.pending_tick.is_none()
            && state
                .next_render_us
                .is_some_and(|deadline| now_us as f64 >= deadline)
    });
    if render_due {
        let deadline_hint = PREVIEW_SCHED.with(|cell| {
            let mut state = cell.borrow_mut();
            state.next_render_us = None;
            state.next_submit_us
        });
        let outcome = render_preview_textures(app_rc);
        match outcome {
            PreviewRenderOutcome::Ready => {
                PREVIEW_SCHED.with(|cell| {
                    let mut state = cell.borrow_mut();
                    state.render_ready = true;
                    state.next_render_us = None;
                    if state.next_submit_us.is_none() && state.awaiting.is_none() {
                        state.next_submit_us = Some(deadline_hint.unwrap_or(now_us as f64));
                    }
                });
            }
            PreviewRenderOutcome::NoChange => {
                PREVIEW_SCHED.with(|cell| {
                    let mut state = cell.borrow_mut();
                    state.render_ready = false;
                    state.next_render_us = Some(now_us as f64 + period_us);
                    state.next_submit_us = None;
                    state.last_presentation_us = None;
                    state.awaiting = None;
                });
            }
            PreviewRenderOutcome::Retry => {
                PREVIEW_SCHED.with(|cell| {
                    let mut state = cell.borrow_mut();
                    state.next_render_us = Some(now_us as f64 + 4_000.0);
                });
            }
        }
    }

    let (pending, ready, due, deadline) = PREVIEW_SCHED.with(|cell| {
        let state = cell.borrow();
        (
            state.pending_tick.is_some() || state.awaiting.is_some(),
            state.render_ready && state.next_render_us.is_none(),
            state
                .next_submit_us
                .is_some_and(|deadline| now_us as f64 >= deadline),
            state.next_submit_us,
        )
    });
    if pending || !ready {
        return;
    }
    if due {
        let deadline_us = deadline.unwrap_or(now_us as f64);
        PREVIEW_SCHED.with(|cell| {
            let mut state = cell.borrow_mut();
            cancel_deadline_source(&mut state);
            state.next_submit_us = None;
            state.render_ready = false;
        });
        request_presentation_tick(app_rc, period_us, Some(deadline_us));
    } else if let Some(deadline) = deadline {
        schedule_deadline_wakeup(app_rc, deadline);
    }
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

fn build_dmabuf_texture(
    display: &gtk4::gdk::Display,
    formats: &gtk4::gdk::DmabufFormats,
    export: ExportedPreview,
) -> Result<gtk4::gdk::Texture, ()> {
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
    match unsafe { builder.build_with_release_func(move || release_for_texture.release()) } {
        Ok(texture) => Ok(texture.upcast()),
        Err(_) => {
            release.release();
            Err(())
        }
    }
}

pub(crate) fn present_dmabuf_picture(
    display: &gtk4::gdk::Display,
    formats: &gtk4::gdk::DmabufFormats,
    picture: &gtk4::Picture,
    export: ExportedPreview,
) -> Result<(), ()> {
    let texture = build_dmabuf_texture(display, formats, export)?;
    picture.set_paintable(Some(&texture));
    Ok(())
}

fn build_memory_texture(data: Vec<u8>, w: u32, h: u32) -> gtk4::gdk::Texture {
    let bytes = glib::Bytes::from_owned(data);
    let tex = gtk4::gdk::MemoryTexture::new(
        w as i32,
        h as i32,
        gtk4::gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        (w * 4) as usize,
    );
    tex.upcast()
}

pub(crate) fn set_memory_picture(picture: &gtk4::Picture, data: Vec<u8>, w: u32, h: u32) {
    let tex = build_memory_texture(data, w, h);
    picture.set_paintable(Some(&tex));
}

enum PreviewRenderOutcome {
    Ready,
    NoChange,
    Retry,
}

/// Renders the next steady-state Preview/Program frame and keeps the resulting
/// textures until the presentation deadline. Rendering early leaves enough
/// slack between compositor refreshes for scene composition and DMA-BUF export
/// to finish before the short presentation callback taxes the frame budget.
fn render_preview_textures(app_rc: &Rc<RefCell<App>>) -> PreviewRenderOutcome {
    let ui_opt = take_ui();
    let Some(mut ui) = ui_opt else {
        return PreviewRenderOutcome::NoChange;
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
        ui.pending_preview_texture = None;
        ui.pending_program_texture = None;
        put_ui(ui);
        return PreviewRenderOutcome::NoChange;
    }
    if !studio {
        ui.program_busy_retry = false;
        ui.pending_program_texture = None;
    }
    let changed = {
        let mut app = app_rc.borrow_mut();
        app.engine.render_previews(studio)
    };
    if !changed && !ui.preview_busy_retry && !(studio && ui.program_busy_retry) {
        ui.pending_preview_texture = None;
        ui.pending_program_texture = None;
        put_ui(ui);
        return PreviewRenderOutcome::NoChange;
    }

    let present_preview = ui.preview_busy_retry || changed;
    let present_program = studio && (ui.program_busy_retry || changed);

    let display = gtk4::prelude::WidgetExt::display(&ui.window);
    if !ui.dmabuf_disabled && ui.dmabuf_formats.is_none() {
        ui.dmabuf_formats = Some(display.dmabuf_formats());
    }
    let mut dmabuf_failed = false;
    let mut preview_ready = false;
    let mut program_ready = false;
    let mut fallback_preview = ui.dmabuf_disabled && present_preview;
    let mut fallback_program = ui.dmabuf_disabled && present_program;
    let mut retry = false;

    if !ui.dmabuf_disabled && (present_preview || present_program) {
        let formats = ui
            .dmabuf_formats
            .as_ref()
            .expect("dmabuf formats cached above")
            .clone();
        let mut app = app_rc.borrow_mut();
        if present_preview {
            match app.engine.export_preview_dmabuf() {
                Ok(export) => match build_dmabuf_texture(&display, &formats, export) {
                    Ok(texture) => {
                        ui.pending_preview_texture = Some(texture);
                        ui.preview_busy_retry = false;
                        preview_ready = true;
                    }
                    Err(()) => {
                        dmabuf_failed = true;
                        fallback_preview = true;
                        ui.preview_busy_retry = false;
                    }
                },
                Err(PreviewExportError::Busy) => {
                    ui.preview_busy_retry = true;
                    retry = true;
                }
                Err(PreviewExportError::Unavailable) => {
                    dmabuf_failed = true;
                    fallback_preview = true;
                    ui.preview_busy_retry = false;
                }
            }
        }
        if present_program {
            match app.engine.export_program_preview_dmabuf() {
                Ok(export) => match build_dmabuf_texture(&display, &formats, export) {
                    Ok(texture) => {
                        ui.pending_program_texture = Some(texture);
                        ui.program_busy_retry = false;
                        program_ready = true;
                    }
                    Err(()) => {
                        dmabuf_failed = true;
                        fallback_program = true;
                        ui.program_busy_retry = false;
                    }
                },
                Err(PreviewExportError::Busy) => {
                    ui.program_busy_retry = true;
                    retry = true;
                }
                Err(PreviewExportError::Unavailable) => {
                    dmabuf_failed = true;
                    fallback_program = true;
                    ui.program_busy_retry = false;
                }
            }
        }
    }
    if dmabuf_failed {
        ui.dmabuf_disabled = true;
        ui.preview_busy_retry = false;
        ui.program_busy_retry = false;
        if present_preview && !preview_ready {
            fallback_preview = true;
        }
        if present_program && !program_ready {
            fallback_program = true;
        }
        if !ui.dmabuf_warned {
            ui.dmabuf_warned = true;
            log::warn!("DMA-BUF preview presentation unavailable; falling back to CPU readback");
        }
    }
    if fallback_preview || fallback_program {
        let mut app = app_rc.borrow_mut();
        if fallback_preview {
            if let Some((data, w, h)) = app.engine.read_preview() {
                ui.pending_preview_texture = Some(build_memory_texture(data, w, h));
                preview_ready = true;
            }
        }
        if fallback_program {
            if let Some((data, w, h)) = app.engine.read_program_preview() {
                ui.pending_program_texture = Some(build_memory_texture(data, w, h));
                program_ready = true;
            }
        }
    }
    if retry && !preview_ready && !program_ready {
        ui.pending_preview_texture = None;
        ui.pending_program_texture = None;
        put_ui(ui);
        return PreviewRenderOutcome::Retry;
    }
    let ready = (present_preview && preview_ready) || (present_program && program_ready);
    put_ui(ui);
    if ready {
        PreviewRenderOutcome::Ready
    } else {
        PreviewRenderOutcome::NoChange
    }
}

fn present_pending_previews(app_rc: &Rc<RefCell<App>>) -> bool {
    let ui_opt = take_ui();
    let Some(mut ui) = ui_opt else {
        return false;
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
        ui.pending_preview_texture = None;
        ui.pending_program_texture = None;
        put_ui(ui);
        return false;
    }
    let preview = ui.pending_preview_texture.take();
    let program = ui.pending_program_texture.take();
    if preview.is_none() && (!studio || program.is_none()) {
        put_ui(ui);
        return false;
    }
    if let Some(texture) = preview {
        ui.preview_picture.set_paintable(Some(&texture));
    }
    if studio {
        if let Some(texture) = program {
            ui.program_picture.set_paintable(Some(&texture));
        }
    }
    ui.window.queue_draw();
    put_ui(ui);
    true
}

fn tick_preview(app_rc: &Rc<RefCell<App>>, render: bool) -> bool {
    let ui_opt = take_ui();
    let Some(mut ui) = ui_opt else {
        return false;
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
        return false;
    }
    if !studio {
        ui.program_busy_retry = false;
    }
    let changed = if render {
        let mut app = app_rc.borrow_mut();
        app.engine.render_previews(studio)
    } else {
        false
    };
    if !changed && !ui.preview_busy_retry && !(studio && ui.program_busy_retry) {
        put_ui(ui);
        return false;
    }

    let present_preview = ui.preview_busy_retry || changed;
    let present_program = studio && (ui.program_busy_retry || changed);

    let display = gtk4::prelude::WidgetExt::display(&ui.window);
    if !ui.dmabuf_disabled && ui.dmabuf_formats.is_none() {
        ui.dmabuf_formats = Some(display.dmabuf_formats());
    }
    let mut dmabuf_failed = false;
    let mut preview_presented = false;
    let mut program_presented = false;
    let mut fallback_preview = ui.dmabuf_disabled && present_preview;
    let mut fallback_program = ui.dmabuf_disabled && present_program;

    if !ui.dmabuf_disabled && (present_preview || present_program) {
        let formats = ui
            .dmabuf_formats
            .as_ref()
            .expect("dmabuf formats cached above")
            .clone();
        let mut app = app_rc.borrow_mut();
        if present_preview {
            match app.engine.export_preview_dmabuf() {
                Ok(export) => {
                    match present_dmabuf_picture(&display, &formats, &ui.preview_picture, export) {
                        Ok(()) => {
                            ui.preview_busy_retry = false;
                            preview_presented = true;
                        }
                        Err(()) => {
                            dmabuf_failed = true;
                            fallback_preview = true;
                            ui.preview_busy_retry = false;
                        }
                    }
                }
                Err(PreviewExportError::Busy) => ui.preview_busy_retry = true,
                Err(PreviewExportError::Unavailable) => {
                    dmabuf_failed = true;
                    fallback_preview = true;
                    ui.preview_busy_retry = false;
                }
            }
        }
        if present_program {
            match app.engine.export_program_preview_dmabuf() {
                Ok(export) => {
                    match present_dmabuf_picture(&display, &formats, &ui.program_picture, export) {
                        Ok(()) => {
                            ui.program_busy_retry = false;
                            program_presented = true;
                        }
                        Err(()) => {
                            dmabuf_failed = true;
                            fallback_program = true;
                            ui.program_busy_retry = false;
                        }
                    }
                }
                Err(PreviewExportError::Busy) => ui.program_busy_retry = true,
                Err(PreviewExportError::Unavailable) => {
                    dmabuf_failed = true;
                    fallback_program = true;
                    ui.program_busy_retry = false;
                }
            }
        }
    }
    if dmabuf_failed {
        ui.dmabuf_disabled = true;
        ui.preview_busy_retry = false;
        ui.program_busy_retry = false;
        if present_preview && !preview_presented {
            fallback_preview = true;
        }
        if present_program && !program_presented {
            fallback_program = true;
        }
        if !ui.dmabuf_warned {
            ui.dmabuf_warned = true;
            log::warn!("DMA-BUF preview presentation unavailable; falling back to CPU readback");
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
    // Keep the main window frame cycle painting the new picture so GTK
    // commits it in the same compositor frame instead of occasionally
    // deferring the paint by an extra refresh.
    ui.window.queue_draw();
    put_ui(ui);
    true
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
        pending_scene_id,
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
            app.engine.pending_scene_id().map(str::to_string),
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
        || pending_scene_id != ui.last_pending_scene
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
        ui.last_pending_scene = pending_scene_id.clone();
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
    let scene_change_locked = transition_active || pending_scene_id.is_some();
    ui.studio_toggle.set_sensitive(!scene_change_locked);
    ui.cut_button.set_sensitive(!scene_change_locked);
    ui.transition_button.set_sensitive(!scene_change_locked);
    if transition_active != ui.last_transition_active {
        ui.last_transition_active = transition_active;
        ui.editor_overlay.queue_draw();
    }
    let studio_tip = if transition_active {
        "Studio Mode is locked during a transition"
    } else if pending_scene_id.is_some() {
        "Studio Mode is locked while a scene change is pending"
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
        if ui.record_button.label().as_deref() != Some("Stop") {
            ui.record_button.set_label("Stop");
        }
        if !ui.record_button.has_css_class("destructive-action") {
            ui.record_button.add_css_class("destructive-action");
        }
        if !ui.pause_button.is_visible() {
            ui.pause_button.set_visible(true);
        }
        let pause_icon = if rec_paused.unwrap_or(false) {
            "media-playback-start-symbolic"
        } else {
            "media-playback-pause-symbolic"
        };
        if ui.pause_button.icon_name().as_deref() != Some(pause_icon) {
            ui.pause_button.set_icon_name(pause_icon);
        }
    } else {
        if ui.record_button.label().as_deref() != Some("Record") {
            ui.record_button.set_label("Record");
        }
        ui.record_button.remove_css_class("destructive-action");
        if ui.pause_button.is_visible() {
            ui.pause_button.set_visible(false);
        }
    }
    if stream_active {
        if ui.stream_button.label().as_deref() != Some("Stop Stream") {
            ui.stream_button.set_label("Stop Stream");
        }
        if !ui.stream_button.has_css_class("destructive-action") {
            ui.stream_button.add_css_class("destructive-action");
        }
    } else {
        if ui.stream_button.label().as_deref() != Some("Stream") {
            ui.stream_button.set_label("Stream");
        }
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
    if ui.status_streaming.root.is_visible() != stream_active {
        ui.status_streaming.set_visible(stream_active);
    }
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
    let pending_text = pending_scene_id
        .as_ref()
        .and_then(|id| profile_snapshot.scene(id))
        .map(|scene| format!("Waiting for {}…", scene.name));
    let pending_visible = pending_text.is_some();
    if let Some(text) = pending_text {
        if ui.pending_status.text() != text {
            ui.pending_status.set_text(&text);
        }
    }
    if ui.pending_status.is_visible() != pending_visible {
        ui.pending_status.set_visible(pending_visible);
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
    match camerino_host::metrics::format_vram(ui.gpu_monitor.vram_reading()) {
        Some(text) => {
            ui.metric_vram.set_visible(true);
            ui.metric_vram.set_text(&text);
        }
        None => ui.metric_vram.set_visible(false),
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

    // Background Removal status/error label in the Camera Inspector section
    {
        let status_info = ui.inspector_background_status.borrow().clone();
        if let Some((sid, label)) = status_info {
            let (status, downloading) = {
                let app = app_rc.borrow();
                (
                    app.engine.background_removal_status(&sid),
                    app.engine.background_removal_downloading(&sid),
                )
            };
            match status {
                Some(status) => {
                    if label.text().as_str() != status {
                        label.set_text(&status);
                    }
                    if downloading {
                        label.remove_css_class("error");
                        label.add_css_class("dim-label");
                    } else {
                        label.remove_css_class("dim-label");
                        label.add_css_class("error");
                    }
                    label.set_visible(true);
                }
                None => label.set_visible(false),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_ms(d: Duration, expected: f64) {
        assert!((d.as_secs_f64() * 1000.0 - expected).abs() < 0.01);
    }

    #[test]
    fn preview_period_uses_configured_fps() {
        approx_ms(preview_period(30), 1000.0 / 30.0);
        approx_ms(preview_period(60), 1000.0 / 60.0);
        approx_ms(preview_period(120), 1000.0 / 120.0);
        approx_ms(preview_period(240), 1000.0 / 240.0);
        approx_ms(preview_period(0), 1000.0);
    }

    #[test]
    fn preview_period_is_capped_to_refresh_interval() {
        assert!((preview_period_us(15, 16_667) - 66_666.666).abs() < 1.0);
        assert!((preview_period_us(30, 16_667) - 33_333.333).abs() < 1.0);
        assert_eq!(preview_period_us(240, 16_667), 16_667.0);
        assert_eq!(preview_period_us(240, 6_944), 6_944.0);
    }

    #[test]
    fn advance_deadline_preserves_configured_period() {
        let refresh = 16_667.0;
        let period = preview_period_us(15, 16_667);
        let deadline = 1_000_000.0;
        let first = advance_deadline(deadline, 2_000_000, None, period, refresh);
        assert!((first - (2_000_000.0 + period - refresh + 5_000.0)).abs() < 0.01);
        let next = advance_deadline(deadline, 2_000_000, Some(2_000_000), period, refresh);
        assert!((next - (deadline + period)).abs() < 0.01);
    }
}
