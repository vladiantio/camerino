mod app;
mod audio;
mod capture;
mod engine;
mod gui;
mod ipc;
mod metrics;
mod notify;
mod preview_snap;
mod profiles;
mod secrets;
mod tray;
mod web;

pub use camerino_model::{bounds, config, history, snapping};

use crate::app::App;
use crate::ipc::{Request, Response};
use gio::prelude::*;
use libadwaita as adw;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

fn print_usage() {
    println!(
        "Camerino — lightweight capture, recording and streaming\n\n\
         Usage:\n  \
         camerino                         Open or show the Camerino window\n  \
         camerino record [action]         start | stop | toggle | pause | resume (default: toggle)\n  \
         camerino stream [action]         start | stop | toggle (default: toggle)\n  \
         camerino scene <name|next|prev> [--cut]\n  \
         camerino profile list|switch <name>\n  \
         camerino status [--json]\n  \
         camerino quit\n  \
         camerino --help\n"
    );
}

fn print_response(resp: Response, json: bool) -> i32 {
    if !resp.ok {
        if let Some(m) = resp.message {
            eprintln!("{m}");
        }
        return 1;
    }
    if json {
        if let Some(data) = resp.data {
            println!(
                "{}",
                serde_json::to_string_pretty(&data).unwrap_or_default()
            );
        } else if let Some(m) = resp.message {
            println!("{m}");
        }
    } else if let Some(m) = resp.message {
        println!("{m}");
    }
    0
}

fn run_server(show_gui: bool, started_headless: bool) -> i32 {
    crate::web::configure_gstreamer_ranks();
    let app_rc = match App::new(started_headless) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("camerino: {e}");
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
        eprintln!("camerino: failed to initialize GTK/libadwaita: {e}");
        return 1;
    }
    let main_loop = glib::MainLoop::new(None, false);
    {
        let mut app = app_rc.borrow_mut();
        app.application = Some(application.clone());
        app.main_loop = Some(main_loop.clone());
    }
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
        crate::app::process_control_requests(&app_rc_timer);
        crate::app::handle_tray_actions(&app_rc_timer);
        let now = Instant::now();
        // Publish the preview before the engine queues Output conversion and
        // readback in this iteration, so preview presentation never waits on
        // Output GPU work.
        let transition_driven = crate::gui::sync_transition_preview_driver(&app_rc_timer);
        if !transition_driven && now >= next_preview.get() {
            let period = crate::gui::preview_frame_interval(&app_rc_timer);
            let mut next = next_preview.get() + period;
            if next + period < now {
                next = now + period;
            }
            next_preview.set(next);
            crate::gui::tick_preview(&app_rc_timer);
        }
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
            crate::gui::tick_ui(&app_rc_timer, now);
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

fn main() {
    std::process::exit(real_main());
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        if ipc::is_running() {
            match ipc::send_request(&Request::Show) {
                Ok(resp) => return print_response(resp, false),
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            }
        }
        return run_server(true, false);
    }
    match args[0].as_str() {
        "__serve" => {
            let headless = args.iter().any(|a| a == "--headless");
            run_server(!headless, headless)
        }
        "show" => {
            if ipc::is_running() {
                match ipc::send_request(&Request::Show) {
                    Ok(resp) => print_response(resp, false),
                    Err(e) => {
                        eprintln!("{e}");
                        1
                    }
                }
            } else {
                run_server(true, false)
            }
        }
        "record" => {
            let action = args.get(1).cloned().unwrap_or_else(|| "toggle".to_string());
            if !["start", "stop", "toggle", "pause", "resume"].contains(&action.as_str()) {
                eprintln!(
                    "Unknown record action '{action}' (use start, stop, toggle, pause or resume)"
                );
                return 2;
            }
            command_with_background(Request::Record { action })
        }
        "stream" => {
            let action = args.get(1).cloned().unwrap_or_else(|| "toggle".to_string());
            if !["start", "stop", "toggle"].contains(&action.as_str()) {
                eprintln!("Unknown stream action '{action}' (use start, stop or toggle)");
                return 2;
            }
            command_with_background(Request::Stream { action })
        }
        "scene" => {
            let mut cut = false;
            let mut target: Option<String> = None;
            for a in args.iter().skip(1) {
                if a == "--cut" {
                    cut = true;
                } else if target.is_none() {
                    target = Some(a.clone());
                } else {
                    eprintln!("Unexpected argument: {a}");
                    return 2;
                }
            }
            let Some(target) = target else {
                eprintln!("Usage: camerino scene <name|next|prev> [--cut]");
                return 2;
            };
            command_with_background(Request::Scene { target, cut })
        }
        "profile" => match args.get(1).map(|s| s.as_str()) {
            Some("list") | None => {
                let global = config::load_global();
                let profiles = config::list_profiles();
                if profiles.is_empty() {
                    println!("(no profiles)");
                }
                for p in profiles {
                    if p == global.active_profile {
                        println!("* {p}");
                    } else {
                        println!("  {p}");
                    }
                }
                0
            }
            Some("switch") => {
                let Some(name) = args.get(2) else {
                    eprintln!("Usage: camerino profile switch <name>");
                    return 2;
                };
                if ipc::is_running() {
                    match ipc::send_request(&Request::ProfileSwitch { name: name.clone() }) {
                        Ok(resp) => print_response(resp, false),
                        Err(e) => {
                            eprintln!("{e}");
                            1
                        }
                    }
                } else {
                    match config::set_active_profile(name) {
                        Ok(()) => {
                            println!("Switched to profile '{name}'");
                            0
                        }
                        Err(e) => {
                            eprintln!("{e}");
                            1
                        }
                    }
                }
            }
            Some(other) => {
                eprintln!("Unknown profile subcommand '{other}' (use list or switch)");
                2
            }
        },
        "status" => {
            let json = args.iter().any(|a| a == "--json");
            if ipc::is_running() {
                match ipc::send_request(&Request::Status) {
                    Ok(resp) => {
                        if json {
                            return print_response(resp, true);
                        }
                        if resp.ok {
                            if let Some(data) = resp.data {
                                println!(
                                    "Instance:   {}",
                                    data["instance"].as_str().unwrap_or("?")
                                );
                                println!("Profile:    {}", data["profile"].as_str().unwrap_or("?"));
                                println!(
                                    "Recording:  {}{}",
                                    if data["recording"].as_bool().unwrap_or(false) {
                                        "yes"
                                    } else {
                                        "no"
                                    },
                                    data["recording_file"]
                                        .as_str()
                                        .map(|f| format!(" ({f})"))
                                        .unwrap_or_default()
                                );
                                println!(
                                    "Streaming:  {}",
                                    if data["streaming"].as_bool().unwrap_or(false) {
                                        "yes"
                                    } else {
                                        "no"
                                    }
                                );
                                println!(
                                    "Preview:    {}",
                                    data["preview_scene"].as_str().unwrap_or("?")
                                );
                                println!(
                                    "Program:    {}",
                                    data["program_scene"].as_str().unwrap_or("?")
                                );
                                println!(
                                    "Tray icon:  {}",
                                    if data["tray_visible"].as_bool().unwrap_or(false) {
                                        "visible"
                                    } else {
                                        "hidden"
                                    }
                                );
                            }
                            0
                        } else {
                            1
                        }
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        1
                    }
                }
            } else {
                let data = serde_json::json!({
                    "instance": "none",
                    "recording": false,
                    "streaming": false,
                });
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&data).unwrap_or_default()
                    );
                } else {
                    println!("Camerino is not running");
                }
                0
            }
        }
        "quit" => {
            if ipc::is_running() {
                match ipc::send_request(&Request::Quit) {
                    Ok(resp) => print_response(resp, false),
                    Err(e) => {
                        eprintln!("{e}");
                        1
                    }
                }
            } else {
                println!("Camerino is not running");
                0
            }
        }
        "help" | "--help" | "-h" => {
            print_usage();
            0
        }
        other => {
            eprintln!("Unknown command '{other}'. Run 'camerino --help'.");
            2
        }
    }
}

fn command_with_background(req: Request) -> i32 {
    match ipc::send_or_spawn(&req) {
        Ok(resp) => print_response(resp, false),
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
