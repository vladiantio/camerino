use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Show,
    Quit {
        #[serde(default)]
        confirmed: bool,
    },
    Status,
    Record {
        action: String,
    },
    Stream {
        action: String,
    },
    Scene {
        target: String,
        cut: bool,
    },
    ProfileSwitch {
        name: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl Response {
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: Some(message.into()),
            data: None,
        }
    }

    pub fn ok_data(message: impl Into<String>, data: serde_json::Value) -> Self {
        Self {
            ok: true,
            message: Some(message.into()),
            data: Some(data),
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: Some(message.into()),
            data: None,
        }
    }
}

pub fn socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("camerino.sock");
        }
    }
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/camerino-{uid}.sock"))
}

pub fn send_request(req: &Request) -> Result<Response, String> {
    send_request_timeout(req, Duration::from_secs(15))
}

fn request_may_await_confirmation(req: &Request) -> bool {
    match req {
        Request::Stream { action } => matches!(action.as_str(), "" | "start" | "stop" | "toggle"),
        Request::Quit { confirmed } => !*confirmed,
        _ => false,
    }
}

fn send_request_timeout(req: &Request, timeout: Duration) -> Result<Response, String> {
    let mut stream = UnixStream::connect(socket_path())
        .map_err(|e| format!("Cannot connect to Camerino: {e}"))?;
    let read_timeout = if request_may_await_confirmation(req) {
        None
    } else {
        Some(timeout)
    };
    let _ = stream.set_read_timeout(read_timeout);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Cannot send request: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut response_line = String::new();
    reader
        .read_line(&mut response_line)
        .map_err(|e| format!("No response from Camerino: {e}"))?;
    if response_line.trim().is_empty() {
        return Err("Empty response from Camerino".to_string());
    }
    serde_json::from_str(&response_line).map_err(|e| format!("Invalid response: {e}"))
}

pub fn is_running() -> bool {
    UnixStream::connect(socket_path()).is_ok()
}

pub fn spawn_headless_server() -> Result<u32, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot locate executable: {e}"))?;
    let log_path = log_file_path();
    let mut cmd = Command::new(exe);
    cmd.arg("service").arg("run");
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start Camerino background instance: {e}"))?;
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        if is_running() {
            return Ok(pid);
        }
        thread::sleep(Duration::from_millis(40));
    }
    Err(format!(
        "Camerino background instance did not start (see {})",
        log_path.display()
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStatus {
    Running { pid: Option<u32> },
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceStart {
    AlreadyRunning { pid: Option<u32> },
    Started { pid: Option<u32> },
}

/// Current service state, based on a `status` request over the socket.
pub fn service_status() -> ServiceStatus {
    match send_request(&Request::Status) {
        Ok(resp) if resp.ok => {
            let pid = resp
                .data
                .as_ref()
                .and_then(|d| d.get("pid"))
                .and_then(|v| v.as_u64())
                .and_then(|p| u32::try_from(p).ok());
            ServiceStatus::Running { pid }
        }
        Ok(_) => {
            if is_running() {
                ServiceStatus::Running { pid: None }
            } else {
                ServiceStatus::Stopped
            }
        }
        Err(_) => {
            if is_running() {
                ServiceStatus::Running { pid: None }
            } else {
                ServiceStatus::Stopped
            }
        }
    }
}

/// Starts the headless background service if it is not running yet.
pub fn start_service() -> Result<ServiceStart, String> {
    if let ServiceStatus::Running { pid } = service_status() {
        return Ok(ServiceStart::AlreadyRunning { pid });
    }
    let pid = spawn_headless_server()?;
    Ok(ServiceStart::Started { pid: Some(pid) })
}

fn log_file_path() -> PathBuf {
    if let Ok(state) = std::env::var("XDG_STATE_HOME") {
        if !state.is_empty() {
            return PathBuf::from(state).join("camerino").join("camerino.log");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("camerino")
        .join("camerino.log")
}

pub fn send_or_spawn(req: &Request) -> Result<Response, String> {
    match send_request(req) {
        Ok(resp) => Ok(resp),
        Err(_) => {
            spawn_headless_server()?;
            send_request(req)
        }
    }
}

pub struct IncomingRequest {
    pub request: Request,
    pub reply: SyncSender<Response>,
}

pub struct ControlServer {
    queue: Arc<Mutex<VecDeque<IncomingRequest>>>,
    path: PathBuf,
    _thread: Option<JoinHandle<()>>,
}

impl ControlServer {
    pub fn start() -> Result<Self, String> {
        let path = socket_path();
        if path.exists() {
            // If a live server answers, refuse to start a second instance.
            if UnixStream::connect(&path).is_ok() {
                return Err("Another Camerino instance is already running".to_string());
            }
            let _ = fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path)
            .map_err(|e| format!("Cannot bind {}: {e}", path.display()))?;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        let queue: Arc<Mutex<VecDeque<IncomingRequest>>> = Arc::new(Mutex::new(VecDeque::new()));
        let thread_queue = queue.clone();
        let thread = thread::Builder::new()
            .name("camerino-ipc".to_string())
            .spawn(move || {
                for conn in listener.incoming() {
                    let Ok(stream) = conn else { continue };
                    let q = thread_queue.clone();
                    let _ = thread::Builder::new()
                        .name("camerino-ipc-conn".to_string())
                        .spawn(move || handle_connection(stream, q));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            queue,
            path,
            _thread: Some(thread),
        })
    }

    pub fn drain(&self) -> Vec<IncomingRequest> {
        let mut q = self.queue.lock().unwrap();
        q.drain(..).collect()
    }
}

fn handle_connection(stream: UnixStream, queue: Arc<Mutex<VecDeque<IncomingRequest>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }
    let request: Request = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(e) => {
            let resp = Response::err(format!("Invalid request: {e}"));
            let mut s = stream;
            let _ = writeln!(s, "{}", serde_json::to_string(&resp).unwrap_or_default());
            let _ = s.flush();
            return;
        }
    };
    let waits_for_confirmation = request_may_await_confirmation(&request);
    let quit_request = matches!(&request, Request::Quit { .. });
    let (tx, rx): (SyncSender<Response>, Receiver<Response>) = mpsc::sync_channel(1);
    queue
        .lock()
        .unwrap()
        .push_back(IncomingRequest { request, reply: tx });
    let response = if waits_for_confirmation {
        rx.recv().unwrap_or_else(|_| {
            if quit_request {
                Response::err("Quit cancelled")
            } else {
                Response::err("Stream start cancelled")
            }
        })
    } else {
        rx.recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| Response::err("Request timed out"))
    };
    let mut stream = stream;
    let _ = stream.write_all(
        serde_json::to_string(&response)
            .unwrap_or_default()
            .as_bytes(),
    );
    let _ = stream.write_all(b"\n");
    let _ = stream.flush();
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_request_roundtrips_and_legacy_defaults_unconfirmed() {
        let confirmed = Request::Quit { confirmed: true };
        let json = serde_json::to_string(&confirmed).unwrap();
        assert_eq!(json, r#"{"cmd":"quit","confirmed":true}"#);
        let back: Request = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, Request::Quit { confirmed: true }));

        let legacy: Request = serde_json::from_str(r#"{"cmd":"quit"}"#).unwrap();
        assert!(matches!(legacy, Request::Quit { confirmed: false }));
    }

    #[test]
    fn confirmation_timeout_rules_cover_streams_and_unconfirmed_quit() {
        assert!(request_may_await_confirmation(&Request::Quit {
            confirmed: false
        }));
        assert!(!request_may_await_confirmation(&Request::Quit {
            confirmed: true
        }));
        assert!(request_may_await_confirmation(&Request::Stream {
            action: "toggle".into()
        }));
        assert!(!request_may_await_confirmation(&Request::Status));
    }
}
