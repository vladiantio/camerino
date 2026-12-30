use camerino_host::app::App;
use gio::prelude::*;
use libadwaita as adw;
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
    // Control requests and preview scheduling stay on the default priority so
    // CLI/IPC work remains responsive while GTK paints. Engine work runs below
    // redraw so a due preview frame is exported before Output conversion and
    // readback are queued in the same EGL context.
    let app_rc_control = app_rc.clone();
    let main_loop_control = main_loop.clone();
    glib::timeout_add_local(Duration::from_millis(4), move || {
        camerino_host::app::process_control_requests(&app_rc_control);
        camerino_host::app::handle_tray_actions(&app_rc_control);
        camerino_gui::sync_preview_frame_clock(&app_rc_control);
        if app_rc_control.borrow().quitting {
            main_loop_control.quit();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });

    let app_rc_work = app_rc.clone();
    let main_loop_work = main_loop.clone();
    let mut next_tick = Instant::now();
    let mut last_ui = Instant::now() - Duration::from_secs(1);
    let mut last_tray = Instant::now() - Duration::from_secs(1);
    glib::timeout_add_local_full(
        Duration::from_millis(4),
        glib::Priority::DEFAULT_IDLE,
        move || {
            let now = Instant::now();
            camerino_gui::tick_browser(&app_rc_work);
            if now >= next_tick {
                let fps = { app_rc_work.borrow().profile.canvas.fps.max(1) };
                let period = Duration::from_secs_f64(1.0 / fps as f64);
                let mut next = next_tick + period;
                if next + period < now {
                    next = now + period;
                }
                next_tick = next;
                let mut app = app_rc_work.borrow_mut();
                app.engine.tick(now);
                app.handle_engine_events();
            }
            if now.duration_since(last_tray) >= Duration::from_millis(250) {
                last_tray = now;
                app_rc_work.borrow_mut().update_tray();
            }
            if now.duration_since(last_ui) >= Duration::from_millis(30) {
                last_ui = now;
                camerino_gui::tick_ui(&app_rc_work, now);
            }
            if app_rc_work.borrow().quitting {
                main_loop_work.quit();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        },
    );
    main_loop.run();
    drop(app_rc);
    0
}
