use camerino_host::app::App;
use gio::prelude::*;
use libadwaita as adw;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Single composition point: builds the application, installs the real GUI
/// bridge and drives the GTK/libadwaita main loop.
pub fn run_server(show_gui: bool, started_headless: bool) -> i32 {
    camerino_log::init();
    let mode = if started_headless { "headless" } else { "gui" };
    log::info!(
        "Camerino {} starting (pid {}, mode {})",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        mode
    );
    camerino_web::configure_gstreamer_ranks();
    let app_rc = match App::new(started_headless) {
        Ok(a) => a,
        Err(e) => {
            log::error!("{e}");
            return 1;
        }
    };
    if std::env::var_os("GSK_RENDERER").is_none() {
        // The GL renderer lets GTK present the engine's DMA-BUF preview textures
        // without a GPU->CPU->GPU round trip.
        std::env::set_var("GSK_RENDERER", "gl");
    }
    let application = adw::Application::builder()
        .application_id("io.github.camerino.Camerino")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    if let Err(e) = application.register(None::<&gio::Cancellable>) {
        log::error!("failed to initialize GTK/libadwaita: {e}");
        return 1;
    }
    let main_loop = glib::MainLoop::new(None, false);
    app_rc.borrow_mut().gui = Some(camerino_gui::gui_bridge(
        application.clone(),
        main_loop.clone(),
    ));
    if show_gui {
        let app_rc_idle = app_rc.clone();
        glib::idle_add_local_once(move || {
            App::show_window(&app_rc_idle);
        });
    }
    let app_rc_timer = app_rc.clone();
    let main_loop_timer = main_loop.clone();
    let next_tick = Rc::new(Cell::new(Instant::now()));
    let next_preview = Rc::new(Cell::new(Instant::now()));
    let mut last_ui = Instant::now() - Duration::from_secs(1);
    let mut last_tray = Instant::now() - Duration::from_secs(1);
    glib::timeout_add_local(Duration::from_millis(4), move || {
        camerino_host::app::process_control_requests(&app_rc_timer);
        camerino_host::app::handle_tray_actions(&app_rc_timer);
        let now = Instant::now();
        // Publish the preview before the engine queues Output conversion and
        // readback in this iteration, so preview presentation never waits on
        // Output GPU work.
        let transition_driven = camerino_gui::sync_transition_preview_driver(&app_rc_timer);
        if !transition_driven && now >= next_preview.get() {
            let period = camerino_gui::preview_frame_interval(&app_rc_timer);
            let mut next = next_preview.get() + period;
            if next + period < now {
                next = now + period;
            }
            next_preview.set(next);
            camerino_gui::tick_preview(&app_rc_timer);
        }
        camerino_gui::tick_browser(&app_rc_timer);
        if now >= next_tick.get() {
            let fps = { app_rc_timer.borrow().profile.canvas.fps.max(1) };
            let period = Duration::from_secs_f64(1.0 / fps as f64);
            let mut next = next_tick.get() + period;
            if next + period < now {
                next = now + period;
            }
            next_tick.set(next);
            let mut app = app_rc_timer.borrow_mut();
            app.engine.tick(now);
            app.handle_engine_events();
        }
        if now.duration_since(last_tray) >= Duration::from_millis(250) {
            last_tray = now;
            app_rc_timer.borrow_mut().update_tray();
        }
        if now.duration_since(last_ui) >= Duration::from_millis(30) {
            last_ui = now;
            camerino_gui::tick_ui(&app_rc_timer, now);
        }
        let quitting = app_rc_timer.borrow().quitting;
        if quitting {
            main_loop_timer.quit();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
    main_loop.run();
    drop(app_rc);
    0
}
