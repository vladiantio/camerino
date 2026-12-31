use crate::config::{self, WebConfig};
use crate::ipc::Response;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Request, Response as HttpResponse, Server, StatusCode};

const INDEX_HTML: &[u8] = include_bytes!("../../../web/dist/index.html");
const APP_JS: &[u8] = include_bytes!("../../../web/dist/assets/app.js");
const APP_CSS: &[u8] = include_bytes!("../../../web/dist/assets/app.css");

const SESSION_COOKIE: &str = "camerino_session";
const SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const REMEMBER_TTL_SECS: u64 = 400 * 24 * 60 * 60;
const REMEMBER_COOKIE_MAX_AGE: u64 = 400 * 24 * 60 * 60;
const REMEMBER_REFRESH_SECS: u64 = 30 * 24 * 60 * 60;
const LOGIN_WINDOW: Duration = Duration::from_secs(60);
const LOGIN_MAX_FAILURES: usize = 5;
const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_BODY_BYTES: usize = 64 * 1024;

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    let mut file =
        fs::File::open("/dev/urandom").map_err(|e| format!("Cannot open /dev/urandom: {e}"))?;
    file.read_exact(&mut buf)
        .map_err(|e| format!("Cannot read /dev/urandom: {e}"))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes * 2);
    for byte in buf {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(out)
}

fn write_token_file(path: &Path, token: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    file.write_all(token.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    let _ = file.sync_all();
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Returns the stored web token, creating the 0600 file when missing or empty.
pub fn ensure_web_token() -> Result<String, String> {
    let path = config::web_token_path();
    if let Ok(text) = fs::read_to_string(&path) {
        let token = text.trim();
        if !token.is_empty() {
            return Ok(token.to_string());
        }
    }
    let token = random_hex(32)?;
    write_token_file(&path, &token)?;
    Ok(token)
}

/// Replaces the token file with a fresh token and returns it.
pub fn regenerate_token_file() -> Result<String, String> {
    let token = random_hex(32)?;
    write_token_file(&config::web_token_path(), &token)?;
    Ok(token)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8;
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = *a.get(i).unwrap_or(&0);
        let bv = *b.get(i).unwrap_or(&0);
        diff |= av ^ bv;
    }
    diff == 0
}

#[derive(Clone, Debug)]
struct Session {
    remembered: bool,
    expires_at: u64,
    last_refresh: u64,
}

#[derive(Serialize, Deserialize)]
struct StoredSession {
    id: String,
    expires_at: u64,
    last_refresh: u64,
}

#[derive(Serialize, Deserialize)]
struct StoredSessions {
    token_fingerprint: String,
    sessions: Vec<StoredSession>,
}

enum SessionCheck {
    Invalid,
    Valid { refresh_cookie: Option<String> },
}

pub struct WebAuth {
    auth_required: bool,
    token: Mutex<String>,
    sessions: Mutex<HashMap<String, Session>>,
    store_path: Option<PathBuf>,
    failures: Mutex<HashMap<IpAddr, Vec<Instant>>>,
}

enum LoginOutcome {
    LoggedIn(String),
    Invalid,
    RateLimited,
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn token_fingerprint(token: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in token.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn session_cookie(session: &str, remember: bool) -> String {
    if remember {
        format!(
            "{SESSION_COOKIE}={session}; HttpOnly; SameSite=Strict; Path=/; Max-Age={REMEMBER_COOKIE_MAX_AGE}"
        )
    } else {
        format!("{SESSION_COOKIE}={session}; HttpOnly; SameSite=Strict; Path=/")
    }
}

fn clear_session_cookie() -> String {
    format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
}

fn write_sessions_file(path: &Path, payload: &StoredSessions) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
    }
    let data = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("tmp");
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("Cannot write {}: {e}", tmp.display()))?;
        file.write_all(&data)
            .map_err(|e| format!("Cannot write {}: {e}", tmp.display()))?;
        let _ = file.sync_all();
    }
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, path).map_err(|e| format!("Cannot replace {}: {e}", path.display()))
}

impl WebAuth {
    #[cfg(test)]
    fn new(auth_required: bool, token: String) -> Self {
        Self {
            auth_required,
            token: Mutex::new(token),
            sessions: Mutex::new(HashMap::new()),
            store_path: None,
            failures: Mutex::new(HashMap::new()),
        }
    }

    fn with_store(auth_required: bool, token: String, store_path: PathBuf) -> Self {
        let mut sessions = HashMap::new();
        match fs::read_to_string(&store_path) {
            Ok(text) => match serde_json::from_str::<StoredSessions>(&text) {
                Ok(stored) if stored.token_fingerprint == token_fingerprint(&token) => {
                    let now = unix_secs();
                    for entry in stored.sessions {
                        if !entry.id.is_empty() && entry.expires_at > now {
                            sessions.insert(
                                entry.id,
                                Session {
                                    remembered: true,
                                    expires_at: entry.expires_at,
                                    last_refresh: entry.last_refresh,
                                },
                            );
                        }
                    }
                }
                Ok(_) => {
                    log::info!("web sessions file does not match the current token; ignoring it")
                }
                Err(e) => log::warn!(
                    "ignoring invalid web sessions file {}: {e}",
                    store_path.display()
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!(
                "cannot read web sessions file {}: {e}",
                store_path.display()
            ),
        }
        Self {
            auth_required,
            token: Mutex::new(token),
            sessions: Mutex::new(sessions),
            store_path: Some(store_path),
            failures: Mutex::new(HashMap::new()),
        }
    }

    pub fn auth_required(&self) -> bool {
        self.auth_required
    }

    pub fn current_token(&self) -> String {
        self.token.lock().unwrap().clone()
    }

    pub fn regenerate(&self) -> Result<String, String> {
        let token = regenerate_token_file()?;
        *self.token.lock().unwrap() = token.clone();
        {
            let mut sessions = self.sessions.lock().unwrap();
            sessions.clear();
            self.persist(&sessions);
        }
        Ok(token)
    }

    fn persist(&self, sessions: &HashMap<String, Session>) {
        let Some(path) = self.store_path.as_deref() else {
            return;
        };
        let now = unix_secs();
        let stored = sessions
            .iter()
            .filter(|(_, session)| session.remembered && session.expires_at > now)
            .map(|(id, session)| StoredSession {
                id: id.clone(),
                expires_at: session.expires_at,
                last_refresh: session.last_refresh,
            })
            .collect();
        let payload = StoredSessions {
            token_fingerprint: token_fingerprint(&self.token.lock().unwrap()),
            sessions: stored,
        };
        if let Err(e) = write_sessions_file(path, &payload) {
            log::warn!("cannot persist web sessions: {e}");
        }
    }

    fn check_token(&self, candidate: &str) -> bool {
        let token = self.token.lock().unwrap();
        constant_time_eq(candidate.as_bytes(), token.as_bytes())
    }

    fn login(&self, ip: IpAddr, candidate: &str, remember: bool) -> LoginOutcome {
        let now = Instant::now();
        {
            let mut failures = self.failures.lock().unwrap();
            let entry = failures.entry(ip).or_default();
            entry.retain(|t| now.duration_since(*t) < LOGIN_WINDOW);
            if entry.len() >= LOGIN_MAX_FAILURES {
                return LoginOutcome::RateLimited;
            }
        }
        if self.check_token(candidate) {
            self.failures.lock().unwrap().remove(&ip);
            let Ok(session) = random_hex(32) else {
                return LoginOutcome::Invalid;
            };
            let now_secs = unix_secs();
            let entry = if remember {
                Session {
                    remembered: true,
                    expires_at: now_secs.saturating_add(REMEMBER_TTL_SECS),
                    last_refresh: now_secs,
                }
            } else {
                Session {
                    remembered: false,
                    expires_at: now_secs.saturating_add(SESSION_TTL.as_secs()),
                    last_refresh: now_secs,
                }
            };
            {
                let mut sessions = self.sessions.lock().unwrap();
                sessions.insert(session.clone(), entry);
                if remember {
                    self.persist(&sessions);
                }
            }
            LoginOutcome::LoggedIn(session)
        } else {
            let mut failures = self.failures.lock().unwrap();
            let entry = failures.entry(ip).or_default();
            entry.push(now);
            LoginOutcome::Invalid
        }
    }

    fn validate_session(&self, session: &str) -> SessionCheck {
        let now = unix_secs();
        let mut sessions = self.sessions.lock().unwrap();
        let expired: Vec<String> = sessions
            .iter()
            .filter(|(_, entry)| entry.expires_at <= now)
            .map(|(id, _)| id.clone())
            .collect();
        let mut removed_remembered = false;
        for id in expired {
            if sessions.remove(&id).is_some_and(|entry| entry.remembered) {
                removed_remembered = true;
            }
        }
        if removed_remembered {
            self.persist(&sessions);
        }
        let Some(entry) = sessions.get_mut(session) else {
            return SessionCheck::Invalid;
        };
        if entry.remembered && now >= entry.last_refresh.saturating_add(REMEMBER_REFRESH_SECS) {
            entry.last_refresh = now;
            entry.expires_at = now.saturating_add(REMEMBER_TTL_SECS);
            self.persist(&sessions);
            return SessionCheck::Valid {
                refresh_cookie: Some(session_cookie(session, true)),
            };
        }
        SessionCheck::Valid {
            refresh_cookie: None,
        }
    }

    fn logout(&self, session: &str) {
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(entry) = sessions.remove(session) {
            if entry.remembered {
                self.persist(&sessions);
            }
        }
    }
}

fn new_auth(config: &WebConfig) -> Result<Arc<WebAuth>, String> {
    let token = ensure_web_token()?;
    Ok(Arc::new(WebAuth::with_store(
        !config.is_loopback(),
        token,
        config::web_sessions_path(),
    )))
}

#[derive(Clone)]
struct FrameJob {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
    quality: u8,
}

struct Viewer {
    id: u64,
    slot: Mutex<Option<Arc<Vec<u8>>>>,
    cv: Condvar,
    closed: AtomicBool,
    last_progress: Mutex<Instant>,
}

impl Viewer {
    fn new(id: u64) -> Self {
        Self {
            id,
            slot: Mutex::new(None),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
            last_progress: Mutex::new(Instant::now()),
        }
    }

    fn push(&self, frame: Arc<Vec<u8>>) {
        let mut slot = self.slot.lock().unwrap();
        *slot = Some(frame);
        self.cv.notify_all();
    }

    fn wait_frame(&self) -> Option<Arc<Vec<u8>>> {
        let mut slot = self.slot.lock().unwrap();
        loop {
            if let Some(frame) = slot.take() {
                *self.last_progress.lock().unwrap() = Instant::now();
                return Some(frame);
            }
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            let (guard, _) = self
                .cv
                .wait_timeout(slot, Duration::from_millis(500))
                .unwrap();
            slot = guard;
        }
    }

    fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.cv.notify_all();
        }
    }
}

struct MjpegReader {
    viewer: Arc<Viewer>,
    pending: Vec<u8>,
    pos: usize,
}

impl MjpegReader {
    fn new(viewer: Arc<Viewer>) -> Self {
        Self {
            viewer,
            pending: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for MjpegReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.pos < self.pending.len() {
                let n = (self.pending.len() - self.pos).min(buf.len());
                buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
                self.pos += n;
                *self.viewer.last_progress.lock().unwrap() = Instant::now();
                return Ok(n);
            }
            let Some(frame) = self.viewer.wait_frame() else {
                return Ok(0);
            };
            let mut pending = Vec::with_capacity(frame.len() + 128);
            pending
                .extend_from_slice(b"--camerino\r\nContent-Type: image/jpeg\r\nContent-Length: ");
            pending.extend_from_slice(frame.len().to_string().as_bytes());
            pending.extend_from_slice(b"\r\n\r\n");
            pending.extend_from_slice(&frame);
            pending.extend_from_slice(b"\r\n");
            self.pending = pending;
            self.pos = 0;
        }
    }
}

struct ViewerGuard {
    shared: Arc<WebShared>,
    id: u64,
}

impl Drop for ViewerGuard {
    fn drop(&mut self) {
        self.shared.unregister_viewer(self.id);
    }
}

#[derive(Default)]
struct FrameScheduler {
    next_due: Option<Instant>,
    capture_pending: bool,
    was_active: bool,
}

enum WebCommand {
    State,
    Action { endpoint: String, body: Value },
}

struct IncomingWeb {
    command: WebCommand,
    reply: SyncSender<Response>,
}

struct WebShared {
    config: WebConfig,
    auth: Arc<WebAuth>,
    queue: Mutex<VecDeque<IncomingWeb>>,
    viewers: Mutex<Vec<Arc<Viewer>>>,
    next_viewer_id: AtomicU64,
    cached_jpeg: Mutex<Option<Arc<Vec<u8>>>>,
    scheduler: Mutex<FrameScheduler>,
    shutdown: AtomicBool,
}

impl WebShared {
    fn drain_requests(&self) -> Vec<IncomingWeb> {
        self.queue.lock().unwrap().drain(..).collect()
    }

    fn viewer_count(&self) -> usize {
        self.viewers.lock().unwrap().len()
    }

    fn register_viewer(self: &Arc<Self>) -> Result<Arc<Viewer>, ()> {
        if !self.config.preview_enabled {
            return Err(());
        }
        let mut viewers = self.viewers.lock().unwrap();
        viewers.retain(|v| !v.closed.load(Ordering::Acquire));
        if viewers.len() >= self.config.max_viewers.max(1) as usize {
            return Err(());
        }
        let id = self.next_viewer_id.fetch_add(1, Ordering::Relaxed);
        let viewer = Arc::new(Viewer::new(id));
        viewers.push(viewer.clone());
        drop(viewers);
        if let Some(frame) = self.cached_jpeg.lock().unwrap().clone() {
            viewer.push(frame);
        }
        self.scheduler.lock().unwrap().next_due = Some(Instant::now());
        Ok(viewer)
    }

    fn unregister_viewer(&self, id: u64) {
        let empty = {
            let mut viewers = self.viewers.lock().unwrap();
            if let Some(pos) = viewers.iter().position(|v| v.id == id) {
                let viewer = viewers.remove(pos);
                viewer.close();
            }
            viewers.is_empty()
        };
        if empty {
            self.cached_jpeg.lock().unwrap().take();
        }
    }

    fn close_all_viewers(&self) {
        let viewers: Vec<Arc<Viewer>> = self.viewers.lock().unwrap().drain(..).collect();
        for viewer in viewers {
            viewer.close();
        }
        self.cached_jpeg.lock().unwrap().take();
    }

    fn close_stale_viewers(&self) {
        let now = Instant::now();
        let viewers: Vec<Arc<Viewer>> = self.viewers.lock().unwrap().clone();
        let mut stale = Vec::new();
        for viewer in viewers {
            let last = *viewer.last_progress.lock().unwrap();
            if now.duration_since(last) > STREAM_WRITE_TIMEOUT {
                stale.push(viewer);
            }
        }
        if stale.is_empty() {
            return;
        }
        let empty = {
            let mut guard = self.viewers.lock().unwrap();
            for viewer in &stale {
                viewer.close();
            }
            guard.retain(|v| !v.closed.load(Ordering::Acquire));
            guard.is_empty()
        };
        if empty {
            self.cached_jpeg.lock().unwrap().take();
        }
    }

    fn broadcast(&self, frame: Arc<Vec<u8>>) {
        let viewers: Vec<Arc<Viewer>> = self.viewers.lock().unwrap().clone();
        for viewer in viewers {
            viewer.push(frame.clone());
        }
    }

    fn publish_jpeg(&self, frame: Arc<Vec<u8>>) {
        *self.cached_jpeg.lock().unwrap() = Some(frame.clone());
        self.broadcast(frame);
    }
}

pub struct WebServer {
    shared: Arc<WebShared>,
    encode_tx: Option<SyncSender<FrameJob>>,
    shutdown: Arc<AtomicBool>,
    server: Option<Arc<Server>>,
    accept_thread: Option<JoinHandle<()>>,
    encoder_thread: Option<JoinHandle<()>>,
    local_addr: SocketAddr,
    config: WebConfig,
}

impl WebServer {
    pub fn start(config: &WebConfig) -> Result<Self, String> {
        let config = config.clamped();
        let addr = SocketAddr::new(config.bind_ip(), config.port as u16);
        Self::start_on(config, addr)
    }

    fn start_on(config: WebConfig, addr: SocketAddr) -> Result<Self, String> {
        let auth = new_auth(&config)?;
        Self::start_on_with_auth(config, addr, auth)
    }

    fn start_on_with_auth(
        config: WebConfig,
        addr: SocketAddr,
        auth: Arc<WebAuth>,
    ) -> Result<Self, String> {
        let server = Server::http(addr).map_err(|e| format!("Cannot bind {addr}: {e}"))?;
        let local_addr = match server.server_addr() {
            tiny_http::ListenAddr::IP(addr) => addr,
            _ => addr,
        };
        let shared = Arc::new(WebShared {
            config: config.clone(),
            auth,
            queue: Mutex::new(VecDeque::new()),
            viewers: Mutex::new(Vec::new()),
            next_viewer_id: AtomicU64::new(1),
            cached_jpeg: Mutex::new(None),
            scheduler: Mutex::new(FrameScheduler {
                next_due: None,
                capture_pending: true,
                was_active: false,
            }),
            shutdown: AtomicBool::new(false),
        });
        let (tx, rx): (SyncSender<FrameJob>, Receiver<FrameJob>) = mpsc::sync_channel(1);
        let encoder_shared = shared.clone();
        let encoder_thread = thread::Builder::new()
            .name("camerino-web-encode".to_string())
            .spawn(move || encoder_loop(rx, encoder_shared))
            .map_err(|e| e.to_string())?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let server = Arc::new(server);
        let thread_server = server.clone();
        let thread_shared = shared.clone();
        let thread_shutdown = shutdown.clone();
        let accept_thread = thread::Builder::new()
            .name("camerino-web".to_string())
            .spawn(move || {
                while !thread_shutdown.load(Ordering::Acquire) {
                    match thread_server.recv_timeout(Duration::from_millis(200)) {
                        Ok(Some(req)) => {
                            let shared = thread_shared.clone();
                            let _ = thread::Builder::new()
                                .name("camerino-web-req".to_string())
                                .spawn(move || handle_http(req, shared));
                        }
                        Ok(None) => {}
                        Err(e) => {
                            if !thread_shutdown.load(Ordering::Acquire) {
                                log::debug!("web server receive error: {e}");
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            shared,
            encode_tx: Some(tx),
            shutdown,
            server: Some(server),
            accept_thread: Some(accept_thread),
            encoder_thread: Some(encoder_thread),
            local_addr,
            config,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn local_url(&self) -> String {
        url_for(self.config.bind_ip(), self.local_addr.port())
    }

    pub fn viewer_count(&self) -> usize {
        self.shared.viewer_count()
    }

    pub fn preview_enabled(&self) -> bool {
        self.config.preview_enabled
    }

    pub fn auth_required(&self) -> bool {
        self.shared.auth.auth_required()
    }

    pub fn regenerate_token(&self) -> Result<String, String> {
        self.shared.auth.regenerate()
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.close_all_viewers();
        if let Some(server) = self.server.as_ref() {
            server.unblock();
        }
    }
}

impl Drop for WebServer {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(tx) = self.encode_tx.take() {
            drop(tx);
        }
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.encoder_thread.take() {
            let _ = handle.join();
        }
    }
}

pub fn url_for(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(ip) => format!("http://{ip}:{port}/"),
        IpAddr::V6(ip) => format!("http://[{ip}]:{port}/"),
    }
}

fn encoder_loop(rx: Receiver<FrameJob>, shared: Arc<WebShared>) {
    while let Ok(job) = rx.recv() {
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        match encode_jpeg(&job.rgba, job.width, job.height, job.quality) {
            Ok(bytes) => shared.publish_jpeg(Arc::new(bytes)),
            Err(e) => log::warn!("web preview JPEG encode failed: {e}"),
        }
    }
}

fn encode_jpeg(rgba: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, String> {
    let width_u16 = u16::try_from(width).map_err(|_| "preview too large".to_string())?;
    let height_u16 = u16::try_from(height).map_err(|_| "preview too large".to_string())?;
    let mut out = Vec::new();
    {
        let encoder = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
        encoder
            .encode(rgba, width_u16, height_u16, jpeg_encoder::ColorType::Rgba)
            .map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Drains web API requests and schedules web preview frames on the main thread.
pub fn tick(app_rc: &Rc<RefCell<crate::app::App>>) {
    let (shared, encode_tx) = {
        let app = app_rc.borrow();
        let Some(server) = app.web.as_ref() else {
            return;
        };
        (server.shared.clone(), server.encode_tx.clone())
    };
    for item in shared.drain_requests() {
        let resp = match item.command {
            WebCommand::State => {
                let app = app_rc.borrow();
                Response::ok_data("ok", app.web_state_json())
            }
            WebCommand::Action { endpoint, body } => {
                if endpoint == "/api/show" {
                    crate::app::App::show_window(app_rc);
                    Response::ok("Window shown")
                } else {
                    app_rc.borrow_mut().handle_web_action(&endpoint, body)
                }
            }
        };
        let _ = item.reply.send(resp);
    }
    if shared.config.preview_enabled && shared.viewer_count() > 0 {
        shared.close_stale_viewers();
    }
    let active = shared.config.preview_enabled && shared.viewer_count() > 0;
    let period = Duration::from_secs_f64(1.0 / shared.config.preview_fps.max(1) as f64);
    let now = Instant::now();
    let mut capture_pending;
    {
        let mut sched = shared.scheduler.lock().unwrap();
        if !active {
            let was_active = sched.was_active;
            sched.was_active = false;
            sched.next_due = None;
            sched.capture_pending = true;
            drop(sched);
            if was_active {
                app_rc.borrow_mut().engine.render_web_preview(false);
            }
            shared.cached_jpeg.lock().unwrap().take();
            return;
        }
        if !sched.was_active {
            sched.was_active = true;
            sched.next_due = Some(now);
            sched.capture_pending = true;
        }
        let due = sched.next_due.unwrap_or(now);
        if now < due {
            return;
        }
        let mut next = due + period;
        if next <= now {
            next = now + period;
        }
        sched.next_due = Some(next);
        capture_pending = sched.capture_pending;
    }
    let quality = shared.config.preview_quality.clamp(1, 100) as u8;
    let cached_present = shared.cached_jpeg.lock().unwrap().is_some();
    let mut job = None;
    let mut needs_capture = capture_pending || !cached_present;
    {
        let mut app = app_rc.borrow_mut();
        let changed = app.engine.render_web_preview(true);
        if changed {
            needs_capture = true;
        }
        if needs_capture {
            if let Some((rgba, width, height)) = app.engine.read_web_preview() {
                job = Some(FrameJob {
                    rgba,
                    width,
                    height,
                    quality,
                });
            }
        }
    }
    if let Some(job) = job {
        if let Some(tx) = encode_tx.as_ref() {
            match tx.try_send(job) {
                Ok(()) => capture_pending = false,
                Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                    capture_pending = true;
                }
            }
        } else {
            capture_pending = true;
        }
    } else {
        capture_pending = needs_capture;
    }
    shared.scheduler.lock().unwrap().capture_pending = capture_pending;
    let cached = shared.cached_jpeg.lock().unwrap().clone();
    if let Some(jpeg) = cached {
        shared.broadcast(jpeg);
    }
}

fn status_json(status: u16, value: &Value) -> HttpResponse<Cursor<Vec<u8>>> {
    let body = serde_json::to_vec(value)
        .unwrap_or_else(|_| b"{\"ok\":false,\"message\":\"serialization error\"}".to_vec());
    let mut response = HttpResponse::from_data(body)
        .with_status_code(StatusCode(status))
        .with_chunked_threshold(usize::MAX);
    response
        .add_header(Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap());
    response.add_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
    response
}

fn text_response(
    status: u16,
    content_type: &str,
    body: &[u8],
    cache: &str,
) -> HttpResponse<Cursor<Vec<u8>>> {
    let mut response = HttpResponse::from_data(body.to_vec())
        .with_status_code(StatusCode(status))
        .with_chunked_threshold(usize::MAX);
    response.add_header(Header::from_bytes("Content-Type", content_type).unwrap());
    response.add_header(Header::from_bytes("Cache-Control", cache).unwrap());
    response
}

fn header<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers().iter().find_map(|h| {
        if h.field.as_str().as_str().eq_ignore_ascii_case(name) {
            Some(h.value.as_str())
        } else {
            None
        }
    })
}

fn cookie_value(req: &Request, name: &str) -> Option<String> {
    let raw = header(req, "cookie")?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=') {
            if key.trim() == name {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

fn auth_check(
    shared: &WebShared,
    req: &Request,
) -> Result<Option<String>, HttpResponse<Cursor<Vec<u8>>>> {
    if !shared.auth.auth_required() {
        return Ok(None);
    }
    let Some(session) = cookie_value(req, SESSION_COOKIE) else {
        return Err(status_json(
            401,
            &json!({"ok": false, "message": "Authentication required"}),
        ));
    };
    match shared.auth.validate_session(&session) {
        SessionCheck::Valid { refresh_cookie } => Ok(refresh_cookie),
        SessionCheck::Invalid => Err(status_json(
            401,
            &json!({"ok": false, "message": "Authentication required"}),
        )),
    }
}

fn add_cookie_header(response: &mut HttpResponse<Cursor<Vec<u8>>>, cookie: Option<&str>) {
    if let Some(cookie) = cookie {
        response.add_header(Header::from_bytes("Set-Cookie", cookie).unwrap());
    }
}

fn validate_post_headers(req: &Request) -> Result<(), HttpResponse<Cursor<Vec<u8>>>> {
    let content_type = header(req, "content-type").unwrap_or("");
    if !content_type
        .trim()
        .to_ascii_lowercase()
        .starts_with("application/json")
    {
        return Err(status_json(
            415,
            &json!({"ok": false, "message": "Content-Type must be application/json"}),
        ));
    }
    let client = header(req, "x-camerino-client").unwrap_or("");
    if client.trim() != "web" {
        return Err(status_json(
            403,
            &json!({"ok": false, "message": "Missing X-Camerino-Client header"}),
        ));
    }
    if let Some(origin) = header(req, "origin") {
        let Some(host) = header(req, "host") else {
            return Err(status_json(
                403,
                &json!({"ok": false, "message": "Missing Host header"}),
            ));
        };
        let authority = origin
            .trim()
            .strip_prefix("http://")
            .or_else(|| origin.trim().strip_prefix("https://"))
            .and_then(|rest| rest.split('/').next())
            .unwrap_or("");
        if !authority.eq_ignore_ascii_case(host.trim()) {
            return Err(status_json(
                403,
                &json!({"ok": false, "message": "Cross-origin request rejected"}),
            ));
        }
    }
    Ok(())
}

fn read_body(req: &mut Request) -> Result<Value, String> {
    if let Some(len) = req.body_length() {
        if len > MAX_BODY_BYTES {
            return Err("Request body too large".to_string());
        }
    }
    let mut buf = Vec::new();
    req.as_reader()
        .take((MAX_BODY_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Cannot read request body: {e}"))?;
    if buf.len() > MAX_BODY_BYTES {
        return Err("Request body too large".to_string());
    }
    if buf.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&buf).map_err(|e| format!("Invalid JSON body: {e}"))
}

fn send_command(shared: &Arc<WebShared>, command: WebCommand) -> Result<Response, String> {
    let (tx, rx): (SyncSender<Response>, Receiver<Response>) = mpsc::sync_channel(1);
    shared
        .queue
        .lock()
        .unwrap()
        .push_back(IncomingWeb { command, reply: tx });
    rx.recv_timeout(Duration::from_secs(20))
        .map_err(|_| "Camerino did not respond".to_string())
}

fn handle_http(mut req: Request, shared: Arc<WebShared>) {
    let method = req.method().as_str().to_string();
    let path = req.url().split('?').next().unwrap_or("/").to_string();
    match method.as_str() {
        "GET" | "HEAD" => {
            let head_only = method == "HEAD";
            match path.as_str() {
                "/" | "/index.html" => {
                    let response =
                        text_response(200, "text/html; charset=utf-8", INDEX_HTML, "no-cache");
                    if head_only {
                        let _ = req.respond(HttpResponse::empty(StatusCode(200)));
                    } else {
                        let _ = req.respond(response);
                    }
                }
                "/assets/app.js" => {
                    let response =
                        text_response(200, "text/javascript; charset=utf-8", APP_JS, "no-cache");
                    if head_only {
                        let _ = req.respond(HttpResponse::empty(StatusCode(200)));
                    } else {
                        let _ = req.respond(response);
                    }
                }
                "/assets/app.css" => {
                    let response =
                        text_response(200, "text/css; charset=utf-8", APP_CSS, "no-cache");
                    if head_only {
                        let _ = req.respond(HttpResponse::empty(StatusCode(200)));
                    } else {
                        let _ = req.respond(response);
                    }
                }
                "/favicon.ico" => {
                    let _ = req.respond(HttpResponse::empty(StatusCode(204)));
                }
                "/api/state" => {
                    let refresh_cookie = match auth_check(&shared, &req) {
                        Ok(cookie) => cookie,
                        Err(resp) => {
                            let _ = req.respond(resp);
                            return;
                        }
                    };
                    let (status, value) = match send_command(&shared, WebCommand::State) {
                        Ok(resp) if resp.ok => (200, resp.data.unwrap_or_else(|| json!({}))),
                        Ok(resp) => (
                            500,
                            serde_json::to_value(&resp).unwrap_or_else(|_| json!({"ok": false})),
                        ),
                        Err(e) => (504, json!({"ok": false, "message": e})),
                    };
                    let mut response = status_json(status, &value);
                    add_cookie_header(&mut response, refresh_cookie.as_deref());
                    let _ = req.respond(response);
                }
                "/preview.mjpeg" => handle_mjpeg(req, shared),
                _ => {
                    let _ = req.respond(text_response(
                        404,
                        "text/plain; charset=utf-8",
                        b"Not found",
                        "no-store",
                    ));
                }
            }
        }
        "POST" => match path.as_str() {
            "/api/login" => handle_login(req, &shared),
            "/api/logout" => handle_logout(req, &shared),
            "/api/record"
            | "/api/stream"
            | "/api/scene"
            | "/api/studio-mode"
            | "/api/studio/preview"
            | "/api/studio/take"
            | "/api/studio/cut"
            | "/api/profile"
            | "/api/audio/channel"
            | "/api/quit"
            | "/api/show" => {
                if let Err(resp) = validate_post_headers(&req) {
                    let _ = req.respond(resp);
                    return;
                }
                let refresh_cookie = match auth_check(&shared, &req) {
                    Ok(cookie) => cookie,
                    Err(resp) => {
                        let _ = req.respond(resp);
                        return;
                    }
                };
                let body = match read_body(&mut req) {
                    Ok(body) => body,
                    Err(e) => {
                        let mut response = status_json(400, &json!({"ok": false, "message": e}));
                        add_cookie_header(&mut response, refresh_cookie.as_deref());
                        let _ = req.respond(response);
                        return;
                    }
                };
                let command = WebCommand::Action {
                    endpoint: path,
                    body,
                };
                let (status, value) = match send_command(&shared, command) {
                    Ok(resp) => {
                        let status = if resp.ok { 200 } else { 400 };
                        let value =
                            serde_json::to_value(&resp).unwrap_or_else(|_| json!({"ok": false}));
                        (status, value)
                    }
                    Err(e) => (504, json!({"ok": false, "message": e})),
                };
                let mut response = status_json(status, &value);
                add_cookie_header(&mut response, refresh_cookie.as_deref());
                let _ = req.respond(response);
            }
            _ => {
                let _ = req.respond(text_response(
                    404,
                    "text/plain; charset=utf-8",
                    b"Not found",
                    "no-store",
                ));
            }
        },
        _ => {
            let _ = req.respond(text_response(
                405,
                "text/plain; charset=utf-8",
                b"Method not allowed",
                "no-store",
            ));
        }
    }
}

fn handle_login(mut req: Request, shared: &Arc<WebShared>) {
    if let Err(resp) = validate_post_headers(&req) {
        let _ = req.respond(resp);
        return;
    }
    let body = match read_body(&mut req) {
        Ok(body) => body,
        Err(e) => {
            let _ = req.respond(status_json(400, &json!({"ok": false, "message": e})));
            return;
        }
    };
    if !shared.auth.auth_required() {
        let _ = req.respond(status_json(
            200,
            &json!({"ok": true, "message": "Authentication is not required"}),
        ));
        return;
    }
    let token = body.get("token").and_then(|v| v.as_str()).unwrap_or("");
    let remember = body
        .get("remember")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let ip = req
        .remote_addr()
        .map(|a| a.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    match shared.auth.login(ip, token, remember) {
        LoginOutcome::LoggedIn(session) => {
            let cookie = session_cookie(&session, remember);
            let mut response = status_json(200, &json!({"ok": true, "message": "Logged in"}));
            response.add_header(Header::from_bytes("Set-Cookie", cookie).unwrap());
            let _ = req.respond(response);
        }
        LoginOutcome::Invalid => {
            let _ = req.respond(status_json(
                401,
                &json!({"ok": false, "message": "Invalid token"}),
            ));
        }
        LoginOutcome::RateLimited => {
            let _ = req.respond(status_json(
                429,
                &json!({"ok": false, "message": "Too many failed attempts, try again later"}),
            ));
        }
    }
}

fn handle_logout(req: Request, shared: &Arc<WebShared>) {
    if let Err(resp) = validate_post_headers(&req) {
        let _ = req.respond(resp);
        return;
    }
    if let Some(session) = cookie_value(&req, SESSION_COOKIE) {
        shared.auth.logout(&session);
    }
    let cookie = clear_session_cookie();
    let mut response = status_json(200, &json!({"ok": true, "message": "Logged out"}));
    response.add_header(Header::from_bytes("Set-Cookie", cookie).unwrap());
    let _ = req.respond(response);
}

fn handle_mjpeg(req: Request, shared: Arc<WebShared>) {
    if !shared.config.preview_enabled {
        let _ = req.respond(text_response(
            404,
            "text/plain; charset=utf-8",
            b"Preview disabled",
            "no-store",
        ));
        return;
    }
    let refresh_cookie = match auth_check(&shared, &req) {
        Ok(cookie) => cookie,
        Err(resp) => {
            let _ = req.respond(resp);
            return;
        }
    };
    match shared.register_viewer() {
        Ok(viewer) => {
            let guard = ViewerGuard {
                shared: shared.clone(),
                id: viewer.id,
            };
            let mut headers = vec![
                Header::from_bytes(
                    "Content-Type",
                    "multipart/x-mixed-replace; boundary=camerino",
                )
                .unwrap(),
                Header::from_bytes("Cache-Control", "no-cache, no-store, must-revalidate").unwrap(),
                Header::from_bytes("Pragma", "no-cache").unwrap(),
                Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap(),
            ];
            if let Some(cookie) = refresh_cookie {
                headers.push(Header::from_bytes("Set-Cookie", cookie).unwrap());
            }
            let reader = MjpegReader::new(viewer);
            let response = HttpResponse::new(StatusCode(200), headers, reader, None, None);
            let _ = req.respond(response);
            drop(guard);
        }
        Err(()) => {
            let message = format!(
                "Too many viewers (maximum {}).",
                shared.config.max_viewers.max(1)
            );
            let mut response = text_response(
                503,
                "text/plain; charset=utf-8",
                message.as_bytes(),
                "no-store",
            );
            response.add_header(Header::from_bytes("Retry-After", "2").unwrap());
            let _ = req.respond(response);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config(_dir: &Path) -> WebConfig {
        WebConfig {
            enabled: true,
            bind: "127.0.0.1".into(),
            port: 8765,
            preview_enabled: true,
            preview_fps: 15,
            preview_max_width: 1280,
            preview_max_height: 720,
            preview_quality: 80,
            max_viewers: 4,
        }
    }

    #[test]
    fn random_tokens_are_unique_and_hex() {
        let a = random_hex(32).unwrap();
        let b = random_hex(32).unwrap();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn constant_time_compare_matches_equality() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    #[test]
    fn auth_rate_limits_failures_and_manages_sessions() {
        let auth = WebAuth::new(true, "secret-token".to_string());
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        for _ in 0..LOGIN_MAX_FAILURES {
            assert!(matches!(
                auth.login(ip, "wrong", false),
                LoginOutcome::Invalid
            ));
        }
        assert!(matches!(
            auth.login(ip, "secret-token", false),
            LoginOutcome::RateLimited
        ));
        let other = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        let LoginOutcome::LoggedIn(session) = auth.login(other, "secret-token", false) else {
            panic!("expected login");
        };
        assert!(matches!(
            auth.validate_session(&session),
            SessionCheck::Valid { .. }
        ));
        auth.logout(&session);
        assert!(matches!(
            auth.validate_session(&session),
            SessionCheck::Invalid
        ));
    }

    fn temp_sessions_path(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "camerino-web-sessions-{}-{tag}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn remembered_sessions_persist_across_restarts_and_logout() {
        let path = temp_sessions_path("persist");
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let auth = WebAuth::with_store(true, "secret-token".to_string(), path.clone());
        let LoginOutcome::LoggedIn(session) = auth.login(ip, "secret-token", true) else {
            panic!("expected login");
        };
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let reloaded = WebAuth::with_store(true, "secret-token".to_string(), path.clone());
        assert!(matches!(
            reloaded.validate_session(&session),
            SessionCheck::Valid { .. }
        ));

        let other = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        let LoginOutcome::LoggedIn(second) = reloaded.login(other, "secret-token", true) else {
            panic!("expected second login");
        };
        reloaded.logout(&session);
        let after_logout = WebAuth::with_store(true, "secret-token".to_string(), path.clone());
        assert!(matches!(
            after_logout.validate_session(&session),
            SessionCheck::Invalid
        ));
        assert!(matches!(
            after_logout.validate_session(&second),
            SessionCheck::Valid { .. }
        ));

        let changed = WebAuth::with_store(true, "different-token".to_string(), path.clone());
        assert!(matches!(
            changed.validate_session(&second),
            SessionCheck::Invalid
        ));
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(path.with_extension("tmp"));
    }

    #[test]
    fn non_remembered_sessions_are_not_persisted() {
        let path = temp_sessions_path("memory");
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let auth = WebAuth::with_store(true, "secret-token".to_string(), path.clone());
        let LoginOutcome::LoggedIn(session) = auth.login(ip, "secret-token", false) else {
            panic!("expected login");
        };
        assert!(!path.exists());
        let reloaded = WebAuth::with_store(true, "secret-token".to_string(), path.clone());
        assert!(matches!(
            reloaded.validate_session(&session),
            SessionCheck::Invalid
        ));
    }

    #[test]
    fn remembered_session_refreshes_cookie_after_interval() {
        let auth = WebAuth::new(true, "secret-token".to_string());
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let LoginOutcome::LoggedIn(session) = auth.login(ip, "secret-token", true) else {
            panic!("expected login");
        };
        {
            let mut sessions = auth.sessions.lock().unwrap();
            let entry = sessions.get_mut(&session).unwrap();
            entry.last_refresh = unix_secs() - REMEMBER_REFRESH_SECS - 1;
        }
        match auth.validate_session(&session) {
            SessionCheck::Valid {
                refresh_cookie: Some(cookie),
            } => assert!(cookie.contains(&format!("Max-Age={REMEMBER_COOKIE_MAX_AGE}"))),
            _ => panic!("expected refreshed remember cookie"),
        }
        assert!(matches!(
            auth.validate_session(&session),
            SessionCheck::Valid {
                refresh_cookie: None
            }
        ));
    }

    #[test]
    fn auth_not_required_on_loopback() {
        let auth = WebAuth::new(false, "token".to_string());
        assert!(!auth.auth_required());
    }

    #[test]
    fn jpeg_encoder_produces_jpeg_magic() {
        let rgba = vec![255u8; 4 * 4 * 4];
        let jpeg = encode_jpeg(&rgba, 4, 4, 80).unwrap();
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        assert!(jpeg.ends_with(&[0xff, 0xd9]));
    }

    #[test]
    fn viewer_limit_rejects_extra_viewer() {
        let mut cfg = test_config(Path::new("."));
        cfg.max_viewers = 2;
        let shared = Arc::new(WebShared {
            config: cfg,
            auth: Arc::new(WebAuth::new(false, "token".to_string())),
            queue: Mutex::new(VecDeque::new()),
            viewers: Mutex::new(Vec::new()),
            next_viewer_id: AtomicU64::new(1),
            cached_jpeg: Mutex::new(None),
            scheduler: Mutex::new(FrameScheduler::default()),
            shutdown: AtomicBool::new(false),
        });
        let first = shared.register_viewer().unwrap();
        let second = shared.register_viewer().unwrap();
        assert!(shared.register_viewer().is_err());
        shared.unregister_viewer(first.id);
        assert!(shared.register_viewer().is_ok());
        shared.unregister_viewer(second.id);
    }

    #[test]
    fn disabled_preview_rejects_viewers_and_returns_404() {
        let mut cfg = test_config(Path::new("."));
        cfg.preview_enabled = false;
        let shared = Arc::new(WebShared {
            config: cfg.clone(),
            auth: Arc::new(WebAuth::new(false, "token".to_string())),
            queue: Mutex::new(VecDeque::new()),
            viewers: Mutex::new(Vec::new()),
            next_viewer_id: AtomicU64::new(1),
            cached_jpeg: Mutex::new(None),
            scheduler: Mutex::new(FrameScheduler::default()),
            shutdown: AtomicBool::new(false),
        });
        assert!(shared.register_viewer().is_err());
        let auth = Arc::new(WebAuth::new(false, "token".to_string()));
        let server =
            WebServer::start_on_with_auth(cfg, SocketAddr::from(([127, 0, 0, 1], 0)), auth)
                .unwrap();
        assert!(!server.preview_enabled());
        assert_eq!(server.viewer_count(), 0);
        let response = request(server.local_addr(), "GET", "/preview.mjpeg", &[], "");
        assert_eq!(response.status, 404);
        assert_eq!(response.body, "Preview disabled");
    }

    fn test_server(bind: &str, max_viewers: u32) -> (WebServer, SocketAddr, String) {
        let mut config = test_config(Path::new("."));
        config.bind = bind.to_string();
        config.max_viewers = max_viewers;
        let token = "test-token".to_string();
        let auth = Arc::new(WebAuth::new(!config.is_loopback(), token.clone()));
        let server =
            WebServer::start_on_with_auth(config, SocketAddr::from(([127, 0, 0, 1], 0)), auth)
                .unwrap();
        let addr = server.local_addr();
        (server, addr, token)
    }

    struct HttpResponse {
        status: u16,
        headers: String,
        body: String,
    }

    fn request(
        addr: SocketAddr,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> HttpResponse {
        use std::io::{BufRead, BufReader};
        use std::net::TcpStream;
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
        for (name, value) in headers {
            raw.push_str(&format!("{name}: {value}\r\n"));
        }
        raw.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
        stream.write_all(raw.as_bytes()).unwrap();
        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let mut headers_text = String::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some(value) = line
                .to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse::<usize>().ok())
            {
                content_length = value;
            }
            headers_text.push_str(&line);
        }
        let mut body_bytes = vec![0u8; content_length];
        if content_length > 0 {
            reader.read_exact(&mut body_bytes).unwrap();
        }
        HttpResponse {
            status,
            headers: headers_text,
            body: String::from_utf8_lossy(&body_bytes).into_owned(),
        }
    }

    #[test]
    fn http_static_assets_and_auth_flow() {
        let (_server, addr, _token) = test_server("0.0.0.0", 2);
        let index = request(addr, "GET", "/", &[], "");
        assert_eq!(index.status, 200);
        assert!(index.body.contains("id=\"app\""));
        let js = request(addr, "GET", "/assets/app.js", &[], "");
        assert_eq!(js.status, 200);
        assert!(!js.body.is_empty());
        let state = request(addr, "GET", "/api/state", &[], "");
        assert_eq!(state.status, 401);
        let preview = request(addr, "GET", "/preview.mjpeg", &[], "");
        assert_eq!(preview.status, 401);

        let missing_headers = request(
            addr,
            "POST",
            "/api/login",
            &[("Content-Type", "application/json")],
            r#"{"token":"test-token"}"#,
        );
        assert_eq!(missing_headers.status, 403);

        let bad_origin = request(
            addr,
            "POST",
            "/api/login",
            &[
                ("Content-Type", "application/json"),
                ("X-Camerino-Client", "web"),
                ("Origin", "http://evil.example"),
            ],
            r#"{"token":"test-token"}"#,
        );
        assert_eq!(bad_origin.status, 403);

        let bad_token = request(
            addr,
            "POST",
            "/api/login",
            &[
                ("Content-Type", "application/json"),
                ("X-Camerino-Client", "web"),
            ],
            r#"{"token":"wrong"}"#,
        );
        assert_eq!(bad_token.status, 401);

        let login = request(
            addr,
            "POST",
            "/api/login",
            &[
                ("Content-Type", "application/json"),
                ("X-Camerino-Client", "web"),
            ],
            r#"{"token":"test-token"}"#,
        );
        assert_eq!(login.status, 200);
        assert!(login.headers.to_ascii_lowercase().contains("httponly"));
        assert!(login
            .headers
            .to_ascii_lowercase()
            .contains("samesite=strict"));
        assert!(!login.headers.to_ascii_lowercase().contains("max-age"));
        let cookie = login
            .headers
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("set-cookie:")
                    .map(|value| value.trim().split(';').next().unwrap_or("").to_string())
            })
            .expect("session cookie");

        let csrf = request(
            addr,
            "POST",
            "/api/scene",
            &[("Content-Type", "application/json"), ("Cookie", &cookie)],
            r#"{"target":"scene-1"}"#,
        );
        assert_eq!(csrf.status, 403);

        let logout = request(
            addr,
            "POST",
            "/api/logout",
            &[
                ("Content-Type", "application/json"),
                ("X-Camerino-Client", "web"),
                ("Cookie", &cookie),
            ],
            "{}",
        );
        assert_eq!(logout.status, 200);
        assert!(logout.headers.to_ascii_lowercase().contains("max-age=0"));

        let remembered = request(
            addr,
            "POST",
            "/api/login",
            &[
                ("Content-Type", "application/json"),
                ("X-Camerino-Client", "web"),
            ],
            r#"{"token":"test-token","remember":true}"#,
        );
        assert_eq!(remembered.status, 200);
        assert!(remembered
            .headers
            .to_ascii_lowercase()
            .contains(&format!("max-age={REMEMBER_COOKIE_MAX_AGE}")));
    }

    #[test]
    fn http_login_is_rate_limited_per_ip() {
        let (_server, addr, _token) = test_server("0.0.0.0", 2);
        let headers = [
            ("Content-Type", "application/json"),
            ("X-Camerino-Client", "web"),
        ];
        for _ in 0..LOGIN_MAX_FAILURES {
            let response = request(addr, "POST", "/api/login", &headers, r#"{"token":"bad"}"#);
            assert_eq!(response.status, 401);
        }
        let limited = request(
            addr,
            "POST",
            "/api/login",
            &headers,
            r#"{"token":"test-token"}"#,
        );
        assert_eq!(limited.status, 429);
    }
}
