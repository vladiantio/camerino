mod wiring;

use camerino_host::ipc::{self, Request, Response};
use camerino_model::config;
use std::io::{IsTerminal, Write};

const SERVICE_HELP: &str = "\
Manage the Camerino service.

Usage:
  camerino service start              Start the service in the background
  camerino service stop [--force]     Stop the service
  camerino service status             Show whether the service is running
  camerino service restart [--force]  Restart the service (reloads the configuration)
  camerino service run                Run the service in the foreground
  camerino service --help             Show this help
";

const MODELS_HELP: &str = "\
Manage optional Background Removal models.

Usage:
  camerino models download modnet [--force]  Download MODNet and verify its SHA-256
  camerino models --help                     Show this help
";

fn print_usage() {
    println!(
        "Camerino — lightweight capture, recording and streaming\n\n\
         Usage:\n  \
         camerino                         Open or show the Camerino window\n  \
         camerino service <command>       start | stop | status | restart | run\n  \
         camerino record [action]         start | stop | toggle | pause | resume (default: toggle)\n  \
         camerino stream [action]         start | stop | toggle (default: toggle)\n  \
         camerino scene <name|next|prev> [--cut]\n  \
         camerino profile list|switch <name>\n  \
         camerino models download modnet [--force]\n  \
         camerino status [--json]\n  \
         camerino quit [--force]\n  \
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
        return wiring::run_server(true, false);
    }
    match args[0].as_str() {
        "__serve" => {
            let headless = args.iter().any(|a| a == "--headless");
            wiring::run_server(!headless, headless)
        }
        "service" => handle_service(&args[1..]),
        "models" => handle_models(&args[1..]),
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
                wiring::run_server(true, false)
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
                                if let Some(pending) = data["pending_scene"].as_str() {
                                    println!("Pending:    {pending}");
                                }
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
            let mut force = false;
            for a in args.iter().skip(1) {
                if a == "--force" {
                    force = true;
                } else {
                    eprintln!("Usage: camerino quit [--force]");
                    return 2;
                }
            }
            if ipc::is_running() {
                quit_command(force)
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

fn handle_models(args: &[String]) -> i32 {
    let parts: Vec<&str> = args.iter().map(String::as_str).collect();
    match parts.as_slice() {
        ["--help"] | ["-h"] => {
            print!("{MODELS_HELP}");
            0
        }
        ["download", "modnet"] => download_modnet_command(false),
        ["download", "modnet", "--force"] => download_modnet_command(true),
        ["download", "--force", "modnet"] => download_modnet_command(true),
        ["download", other, ..] if *other != "modnet" && !other.starts_with('-') => {
            eprintln!("Unknown model '{other}' (available: modnet)");
            2
        }
        _ => {
            eprint!("{MODELS_HELP}");
            2
        }
    }
}

fn download_modnet_command(force: bool) -> i32 {
    match camerino_vision::download_modnet(force) {
        Ok(path) => {
            println!("MODNet model ready at {}", path.display());
            0
        }
        Err(e) => {
            eprintln!("Failed to download MODNet model: {e}");
            1
        }
    }
}

fn handle_service(args: &[String]) -> i32 {
    let parts: Vec<&str> = args.iter().map(String::as_str).collect();
    match parts.as_slice() {
        [] => {
            eprint!("{SERVICE_HELP}");
            2
        }
        ["--help"] | ["-h"] => {
            print!("{SERVICE_HELP}");
            0
        }
        ["run"] => wiring::run_server(false, true),
        ["start"] => cmd_service_start(),
        ["stop"] => cmd_service_stop(false),
        ["stop", "--force"] => cmd_service_stop(true),
        ["status"] => cmd_service_status(),
        ["restart"] => cmd_service_restart(false),
        ["restart", "--force"] => cmd_service_restart(true),
        ["stop", ..] => {
            eprintln!("Usage: camerino service stop [--force]");
            2
        }
        ["restart", ..] => {
            eprintln!("Usage: camerino service restart [--force]");
            2
        }
        ["start", ..] => {
            eprintln!("Usage: camerino service start");
            2
        }
        ["status", ..] => {
            eprintln!("Usage: camerino service status");
            2
        }
        ["run", ..] => {
            eprintln!("Usage: camerino service run");
            2
        }
        [other, ..] => {
            eprintln!("Unknown service command '{other}'\n");
            eprint!("{SERVICE_HELP}");
            2
        }
    }
}

fn pid_suffix(pid: Option<u32>) -> String {
    match pid {
        Some(pid) => format!(" (pid {pid})"),
        None => String::new(),
    }
}

fn cmd_service_start() -> i32 {
    match ipc::start_service() {
        Ok(ipc::ServiceStart::AlreadyRunning { pid }) => {
            println!("Camerino service is already running{}", pid_suffix(pid));
            0
        }
        Ok(ipc::ServiceStart::Started { pid }) => {
            println!("Camerino service started{}", pid_suffix(pid));
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cmd_service_stop(force: bool) -> i32 {
    if !ipc::is_running() {
        println!("Camerino service is not running");
        return 0;
    }
    match quit_flow(force) {
        Ok(_) => {
            if wait_for_stop() {
                println!("Camerino service stopped");
                0
            } else {
                eprintln!("Camerino service did not stop");
                1
            }
        }
        Err(code) => code,
    }
}

fn cmd_service_status() -> i32 {
    match ipc::service_status() {
        ipc::ServiceStatus::Running { pid } => {
            println!("running{}", pid_suffix(pid));
            0
        }
        ipc::ServiceStatus::Stopped => {
            println!("stopped");
            1
        }
    }
}

fn cmd_service_restart(force: bool) -> i32 {
    let was_running = ipc::is_running();
    if was_running {
        if let Err(code) = quit_flow(force) {
            return code;
        }
        if !wait_for_stop() {
            eprintln!("Camerino service did not stop");
            return 1;
        }
    }
    match ipc::start_service() {
        Ok(ipc::ServiceStart::Started { pid }) => {
            if was_running {
                println!("Camerino service restarted{}", pid_suffix(pid));
            } else {
                println!("Camerino service started{}", pid_suffix(pid));
            }
            0
        }
        Ok(ipc::ServiceStart::AlreadyRunning { pid }) => {
            println!("Camerino service is already running{}", pid_suffix(pid));
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn wait_for_stop() -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if !ipc::is_running() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    !ipc::is_running()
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

/// Runs the quit flow, handling the terminal fallback prompt when the GUI
/// window is unavailable. Returns the final successful response.
fn quit_flow(force: bool) -> Result<Response, i32> {
    let first = match ipc::send_request(&Request::Quit { confirmed: force }) {
        Ok(resp) => resp,
        Err(e) => {
            eprintln!("{e}");
            return Err(1);
        }
    };
    if first.ok {
        return Ok(first);
    }
    if force || first.message.as_deref() != Some(camerino_host::app::WINDOW_UNAVAILABLE_ERROR) {
        if let Some(m) = first.message {
            eprintln!("{m}");
        }
        return Err(1);
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("Quit cancelled");
        return Err(1);
    }
    let data = first.data.as_ref();
    let recording = data
        .and_then(|d| d.get("recording"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let streaming = data
        .and_then(|d| d.get("streaming"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    print!(
        "{}",
        camerino_host::app::quit_prompt_text(recording, streaming)
    );
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let confirmed = std::io::stdin().read_line(&mut answer).is_ok()
        && matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    if !confirmed {
        eprintln!("Quit cancelled");
        return Err(1);
    }
    match ipc::send_request(&Request::Quit { confirmed: true }) {
        Ok(resp) if resp.ok => Ok(resp),
        Ok(resp) => {
            if let Some(m) = resp.message {
                eprintln!("{m}");
            }
            Err(1)
        }
        Err(e) => {
            eprintln!("{e}");
            Err(1)
        }
    }
}

fn quit_command(force: bool) -> i32 {
    match quit_flow(force) {
        Ok(resp) => print_response(resp, false),
        Err(code) => code,
    }
}
