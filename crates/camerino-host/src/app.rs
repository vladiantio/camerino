use crate::config::{
    self, AudioChannelConfig, AudioChannelKind, FilterConfig, GlobalConfig, Profile, SceneConfig,
    SourceConfig, SourceKind, SourcePlacement, WindowClose,
};
use crate::gui_bridge::GuiBridge;
use crate::history::{History, HistoryStep};
use crate::ipc::{ControlServer, Request, Response};
use crate::notify::notify;
use crate::profiles;
use crate::secrets;
use crate::tray::{TrayAction, TrayManager, TrayState};
use camerino_audio::devices::{self, AudioDevice};
use camerino_audio::mixer::BROWSER_SINK;
use camerino_contracts::clock::{system_clock, Clock};
use camerino_engine::media::probe_video_size;
use camerino_engine::{Engine, EngineEvent};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::time::Duration;

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn next_id(prefix: &str) -> String {
    let n = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64 % 100000)
        .unwrap_or(0);
    format!("{prefix}-{t}-{n}")
}

fn next_scene_id(profile: &Profile) -> String {
    let mut idx = profile.scenes.len() + 1;
    let mut id = format!("scene-{idx}");
    while profile.scene(&id).is_some() {
        idx += 1;
        id = format!("scene-{idx}");
    }
    id
}

fn next_numbered_scene_name(profile: &Profile, base: &str, start: usize) -> String {
    let mut n = start;
    loop {
        let candidate = format!("{base} {n}");
        if !profile.scenes.iter().any(|scene| scene.name == candidate) {
            return candidate;
        }
        n += 1;
    }
}

pub fn default_new_scene_name(profile: &Profile) -> String {
    next_numbered_scene_name(profile, "Scene", profile.scenes.len() + 1)
}

pub fn default_duplicate_scene_name(profile: &Profile, scene_id: &str) -> Option<String> {
    let scene = profile.scene(scene_id)?;
    Some(next_numbered_scene_name(profile, scene.name.trim(), 2))
}

pub fn unique_source_name(profile: &Profile, base: &str) -> String {
    if !profile.sources.iter().any(|source| source.name == base) {
        return base.to_string();
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base} {n}");
        if !profile
            .sources
            .iter()
            .any(|source| source.name == candidate)
        {
            return candidate;
        }
        n += 1;
    }
}

pub fn validate_scene_name(
    profile: &Profile,
    exclude_scene_id: Option<&str>,
    name: &str,
) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Scene name cannot be empty".to_string());
    }
    if profile
        .scenes
        .iter()
        .any(|scene| Some(scene.id.as_str()) != exclude_scene_id && scene.name == trimmed)
    {
        return Err(format!("A scene named '{trimmed}' already exists"));
    }
    Ok(trimmed.to_string())
}

fn move_scene_in(profile: &mut Profile, id: &str, up: bool) -> bool {
    let Some(pos) = profile.scenes.iter().position(|scene| scene.id == id) else {
        return false;
    };
    let target = if up {
        pos.checked_sub(1)
    } else if pos + 1 < profile.scenes.len() {
        Some(pos + 1)
    } else {
        None
    };
    let Some(target) = target else {
        return false;
    };
    profile.scenes.swap(pos, target);
    true
}

fn insert_duplicate_scene(
    profile: &mut Profile,
    source_id: &str,
    name: &str,
) -> Result<String, String> {
    let placements = profile
        .scene(source_id)
        .ok_or_else(|| "Scene not found".to_string())?
        .placements
        .clone();
    let name = validate_scene_name(profile, None, name)?;
    let index = profile
        .scenes
        .iter()
        .position(|scene| scene.id == source_id)
        .ok_or_else(|| "Scene not found".to_string())?;
    let id = next_scene_id(profile);
    let mut scene = SceneConfig::new(id.clone(), name);
    scene.placements = placements;
    profile.scenes.insert(index + 1, scene);
    Ok(id)
}

pub const WINDOW_UNAVAILABLE_ERROR: &str = "Camerino window is not available";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingConfirmAction {
    StartStream,
    StopStream,
    Quit,
    RemoveScene(String),
    RemoveSource(String),
}

impl PendingConfirmAction {
    pub fn cancelled_message(&self) -> &'static str {
        match self {
            Self::StartStream => "Stream start cancelled",
            Self::StopStream => "Stream stop cancelled",
            Self::Quit => "Quit cancelled",
            Self::RemoveScene(_) => "Remove scene cancelled",
            Self::RemoveSource(_) => "Remove source cancelled",
        }
    }
}

pub struct App {
    pub clock: Arc<dyn Clock>,
    pub global: GlobalConfig,
    pub profile_name: String,
    pub profile: Profile,
    pub engine: Engine,
    pub tray: TrayManager,
    pub server: ControlServer,
    pub started_headless: bool,
    pub window_visible: bool,
    pub has_window: bool,
    pub gui: Option<Rc<dyn GuiBridge>>,
    pub browser_sink_module: Option<String>,
    pub quitting: bool,
    pub history: History,
    pub profile_rev: u64,
    pub selected_source_id: Option<String>,
    pub selected_audio_channel: Option<String>,
    pub recording_started_by_stream: bool,
    pub web: Option<crate::web::WebServer>,
    pub web_error: Option<String>,
    pub web_revision: u64,
    pub web_event_seq: u64,
    pub web_events: VecDeque<serde_json::Value>,
}

impl App {
    pub fn new(started_headless: bool) -> Result<Rc<RefCell<App>>, String> {
        Self::new_with_clock(started_headless, system_clock())
    }

    pub fn new_with_clock(
        started_headless: bool,
        clock: Arc<dyn Clock>,
    ) -> Result<Rc<RefCell<App>>, String> {
        let (global, mut profile) = config::init_config()?;
        for error in config::migrate_all_profile_settings() {
            log::warn!("{error}");
            notify("Camerino error", &error);
        }
        if let Err(e) =
            config::migrate_legacy_key(&secrets::KeyringStore, &global.active_profile, &mut profile)
        {
            log::warn!("{e}");
            notify("Camerino error", &e);
        }
        let server = ControlServer::start()?;
        let browser_sink_module = devices::load_null_sink(BROWSER_SINK);
        std::env::set_var("PULSE_SINK", BROWSER_SINK);
        let mut engine =
            Engine::new_with_clock(profile.clone(), global.preview.clone(), clock.clone())?;
        engine.set_web_preview_config(global.web.preview_max_width, global.web.preview_max_height);
        let mut web = None;
        let mut web_error = None;
        if global.web.enabled {
            match crate::web::WebServer::start(&global.web) {
                Ok(server) => {
                    log::info!("web interface listening on {}", server.local_url());
                    web = Some(server);
                }
                Err(e) => {
                    log::warn!("web interface unavailable: {e}");
                    notify("Camerino error", &format!("Web interface unavailable: {e}"));
                    web_error = Some(e);
                }
            }
        }
        let history = History::new(&profile);
        let profile_name = global.active_profile.clone();
        log::info!("profile loaded: {profile_name}");
        let app = App {
            clock,
            global,
            profile_name,
            profile,
            engine,
            history,
            tray: TrayManager::new(),
            server,
            started_headless,
            window_visible: false,
            has_window: false,
            gui: None,
            browser_sink_module,
            quitting: false,
            profile_rev: 1,
            selected_source_id: None,
            selected_audio_channel: None,
            recording_started_by_stream: false,
            web,
            web_error,
            web_revision: 1,
            web_event_seq: 0,
            web_events: VecDeque::new(),
        };
        Ok(Rc::new(RefCell::new(app)))
    }

    pub fn migrate_stream_key_if_needed(&mut self) -> Result<(), String> {
        config::migrate_legacy_key(
            &secrets::KeyringStore,
            &self.profile_name,
            &mut self.profile,
        )
    }

    /// Commits an undoable Profile edit: records a history step, applies it to the
    /// engine, saves the Profile and forces a UI rebuild.
    pub fn commit_profile(&mut self, label: &str) {
        self.history
            .record_at(&self.profile, label, None, self.clock.now());
        self.commit_profile_raw();
    }

    /// Commits a Profile change that is outside the undo history (Preferences,
    /// Studio Mode toggle). It never records a step and keeps the redo stack.
    pub fn commit_profile_raw(&mut self) {
        self.history.break_coalesce();
        self.engine.apply_profile(&self.profile);
        if let Err(e) = config::save_profile(&self.profile_name, &self.profile) {
            log::warn!("failed to save profile '{}': {e}", self.profile_name);
            notify("Camerino", &format!("Failed to save profile: {e}"));
        }
        self.profile_rev = self.profile_rev.wrapping_add(1);
    }

    pub fn save_profile_quiet(&mut self) {
        if let Err(e) = config::save_profile(&self.profile_name, &self.profile) {
            log::warn!("failed to save profile '{}': {e}", self.profile_name);
        }
    }

    /// Applies undoable Profile changes to the engine and saves without forcing a full UI
    /// rebuild. `coalesce_key` groups consecutive edits of the same field into one step.
    pub fn apply_live(&mut self, label: &str, coalesce_key: Option<&str>) {
        self.history
            .record_at(&self.profile, label, coalesce_key, self.clock.now());
        self.engine.apply_profile(&self.profile);
        self.save_profile_quiet();
    }

    pub fn undo(&mut self) -> Option<HistoryStep> {
        let step = self.history.undo(&self.profile)?;
        self.history.apply_step(&mut self.profile, &step);
        self.engine.apply_profile(&self.profile);
        self.save_profile_quiet();
        self.profile_rev = self.profile_rev.wrapping_add(1);
        Some(step)
    }

    pub fn redo(&mut self) -> Option<HistoryStep> {
        let step = self.history.redo(&self.profile)?;
        self.history.apply_step(&mut self.profile, &step);
        self.engine.apply_profile(&self.profile);
        self.save_profile_quiet();
        self.profile_rev = self.profile_rev.wrapping_add(1);
        Some(step)
    }

    pub fn handle_engine_events(&mut self) {
        let events: Vec<EngineEvent> = std::mem::take(&mut self.engine.events);
        for ev in events {
            match &ev {
                EngineEvent::Info(msg) => self.push_web_event("info", msg),
                EngineEvent::Error(msg) => self.push_web_event("error", msg),
                EngineEvent::StreamReconnecting => {
                    self.push_web_event("info", "Stream disconnected: reconnecting automatically")
                }
                EngineEvent::StreamReconnected => self.push_web_event("info", "Stream reconnected"),
                EngineEvent::RecordingSaved(path) => {
                    self.push_web_event("info", &format!("Recording saved: {}", path.display()))
                }
                EngineEvent::SourceToken { .. } => {}
            }
            match ev {
                EngineEvent::Info(msg) => notify("Camerino", &msg),
                EngineEvent::Error(msg) => notify("Camerino error", &msg),
                EngineEvent::StreamReconnecting => {
                    notify("Stream disconnected", "Reconnecting automatically");
                }
                EngineEvent::StreamReconnected => {
                    notify(
                        "Stream reconnected",
                        "Streaming to the configured RTMP server",
                    );
                }
                EngineEvent::RecordingSaved(path) => {
                    notify("Recording saved", &path.display().to_string());
                }
                EngineEvent::SourceToken { source_id, token } => {
                    // Restore tokens are engine-owned metadata, not Undo Steps.
                    self.history.set_token(&source_id, token.clone());
                    let mut changed = false;
                    if let Some(src) = self.profile.source_mut(&source_id) {
                        if let SourceKind::Monitor { restore_token }
                        | SourceKind::Window { restore_token } = &mut src.kind
                        {
                            if *restore_token != token {
                                *restore_token = token.clone();
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        self.save_profile_quiet();
                    }
                }
            }
        }
    }

    fn start_recording_output(&mut self) -> Result<(PathBuf, bool), String> {
        let path = self.engine.start_recording()?;
        let shared = self
            .engine
            .recording
            .as_ref()
            .map(|h| h.uses_stream_encoder())
            .unwrap_or(false);
        if shared {
            log::info!(
                "recording started: {} (using stream encoder)",
                path.display()
            );
            notify(
                "Recording started",
                &format!("{} (using stream encoder)", path.display()),
            );
        } else {
            log::info!("recording started: {}", path.display());
            notify("Recording started", &path.display().to_string());
        }
        Ok((path, shared))
    }

    pub fn do_record_action(&mut self, action: &str) -> Result<String, String> {
        let action = if action.is_empty() { "toggle" } else { action };
        match action {
            "start" => {
                let (path, shared) = self.start_recording_output()?;
                self.recording_started_by_stream = false;
                let msg = if shared {
                    format!(
                        "Recording started (using stream encoder): {}",
                        path.display()
                    )
                } else {
                    format!("Recording started: {}", path.display())
                };
                Ok(msg)
            }
            "stop" => {
                let path = self.engine.stop_recording()?;
                self.recording_started_by_stream = false;
                let msg = match path {
                    Some(p) => {
                        log::info!("recording stopped: {}", p.display());
                        format!("Recording stopped: {}", p.display())
                    }
                    None => {
                        log::info!("recording stopped");
                        "Recording stopped".to_string()
                    }
                };
                Ok(msg)
            }
            "toggle" => {
                if self.engine.recording.is_some() {
                    self.do_record_action("stop")
                } else {
                    self.do_record_action("start")
                }
            }
            "pause" => {
                self.engine.pause_recording()?;
                log::info!("recording paused");
                Ok("Recording paused".to_string())
            }
            "resume" => {
                let path = self.engine.resume_recording()?;
                match path {
                    Some(path) => {
                        log::info!("recording resumed: {}", path.display());
                        notify("Recording resumed", &path.display().to_string());
                        Ok(format!("Recording resumed: {}", path.display()))
                    }
                    None => {
                        log::info!("recording resumed");
                        Ok("Recording resumed".to_string())
                    }
                }
            }
            other => Err(format!(
                "Unknown recording action '{other}' (use start, stop, toggle, pause or resume)"
            )),
        }
    }

    pub fn start_stream_now(&mut self) -> Result<String, String> {
        self.migrate_stream_key_if_needed()?;
        let key = secrets::get_stream_key(&self.profile_name)?.unwrap_or_default();
        if let Err(e) = self.engine.start_stream(&key) {
            log::warn!("stream failed to start: {e}");
            return Err(e);
        }
        log::info!("stream started");
        notify("Stream started", "Streaming to the configured RTMP server");
        if should_auto_start_recording(
            self.profile.recording.record_while_streaming,
            self.engine.recording.is_some(),
        ) {
            match self.start_recording_output() {
                Ok(_) => self.recording_started_by_stream = true,
                Err(e) => {
                    log::error!("recording failed to start while streaming: {e}");
                    notify("Camerino error", &format!("Recording failed to start: {e}"));
                }
            }
        }
        Ok("Stream started".to_string())
    }

    pub fn stop_stream_now(&mut self) -> Result<String, String> {
        self.engine.stop_stream()?;
        log::info!("stream stopped");
        let auto_recording = std::mem::take(&mut self.recording_started_by_stream);
        if should_stop_auto_recording(
            auto_recording,
            self.profile.recording.keep_recording_after_stream,
            self.engine.recording.is_some(),
        ) {
            if let Err(e) = self.engine.stop_recording() {
                log::error!("failed to stop automatic recording: {e}");
                notify("Camerino error", &format!("Failed to stop recording: {e}"));
            }
        }
        notify("Stream stopped", "Streaming stopped");
        Ok("Stream stopped".to_string())
    }

    pub fn switch_profile(&mut self, name: &str) -> Result<String, String> {
        if self.engine.has_active_outputs() {
            return Err("Cannot switch profiles while recording or streaming".to_string());
        }
        if self.gui.as_ref().is_some_and(|gui| gui.confirmation_open()) {
            return Err("Cannot switch profiles while a confirmation is open".to_string());
        }
        let name = config::sanitize_profile_name(name)?;
        let mut profile = config::load_profile(&name)?;
        if let Err(e) = config::migrate_profile_settings(&name) {
            log::warn!("{e}");
            notify("Camerino error", &e);
        }
        if let Err(e) = config::migrate_legacy_key(&secrets::KeyringStore, &name, &mut profile) {
            log::warn!("{e}");
            notify("Camerino error", &e);
        }
        let mut global = self.global.clone();
        global.active_profile = name.clone();
        config::save_global(&global)?;
        let old_name = self.profile_name.clone();
        self.global = global;
        self.profile_name = name.clone();
        self.profile = profile;
        self.history.reset(&self.profile);
        self.selected_source_id = None;
        self.selected_audio_channel = None;
        self.engine.reset_for_profile(&self.profile);
        self.profile_rev = self.profile_rev.wrapping_add(1);
        log::info!("profile switched: {old_name} -> {name}");
        Ok(format!("Switched to profile '{name}'"))
    }

    pub fn create_named_profile(&mut self, name: &str) -> Result<String, String> {
        let profile = Profile::default();
        let clean = profiles::create_profile(name, &profile)?;
        self.profile_rev = self.profile_rev.wrapping_add(1);
        Ok(clean)
    }

    pub fn duplicate_named_profile(&mut self, from: &str, to: &str) -> Result<String, String> {
        let clean = profiles::duplicate_profile(from, to)?;
        self.profile_rev = self.profile_rev.wrapping_add(1);
        Ok(clean)
    }

    pub fn rename_named_profile(&mut self, old: &str, new: &str) -> Result<String, String> {
        if self.engine.has_active_outputs() && old == self.profile_name {
            return Err(
                "Cannot rename the active profile while recording or streaming".to_string(),
            );
        }
        let clean = profiles::rename_profile(old, new)?;
        if self.profile_name == old {
            self.profile_name = clean.clone();
            self.global.active_profile = clean.clone();
            let _ = config::save_global(&self.global);
        }
        self.profile_rev = self.profile_rev.wrapping_add(1);
        Ok(clean)
    }

    pub fn delete_named_profile(&mut self, name: &str) -> Result<(), String> {
        if name == self.profile_name {
            return Err("Cannot delete the active profile".to_string());
        }
        profiles::delete_profile(name)?;
        self.profile_rev = self.profile_rev.wrapping_add(1);
        Ok(())
    }

    pub fn add_scene(&mut self, name: &str) -> Result<String, String> {
        let name = if name.trim().is_empty() {
            default_new_scene_name(&self.profile)
        } else {
            validate_scene_name(&self.profile, None, name)?
        };
        let id = next_scene_id(&self.profile);
        self.profile.scenes.push(SceneConfig::new(id.clone(), name));
        self.commit_profile("Add Scene");
        Ok(id)
    }

    pub fn duplicate_scene(&mut self, source_id: &str, name: &str) -> Result<String, String> {
        let id = insert_duplicate_scene(&mut self.profile, source_id, name)?;
        self.commit_profile("Duplicate Scene");
        Ok(id)
    }

    pub fn move_scene(&mut self, id: &str, up: bool) -> bool {
        if !move_scene_in(&mut self.profile, id, up) {
            return false;
        }
        self.commit_profile(if up {
            "Move Scene Up"
        } else {
            "Move Scene Down"
        });
        true
    }

    pub fn rename_scene(&mut self, id: &str, name: &str) -> Result<(), String> {
        let old_name = self
            .profile
            .scene(id)
            .ok_or_else(|| "Scene not found".to_string())?
            .name
            .clone();
        let name = validate_scene_name(&self.profile, Some(id), name)?;
        if old_name == name {
            return Ok(());
        }
        if let Some(scene) = self.profile.scene_mut(id) {
            scene.name = name;
        }
        self.commit_profile("Rename Scene");
        Ok(())
    }

    pub fn remove_scene(&mut self, id: &str) -> Result<(), String> {
        if self.profile.scenes.len() <= 1 {
            return Err("At least one scene is required".to_string());
        }
        if self.profile.scene(id).is_none() {
            return Err("Scene not found".to_string());
        }
        self.profile.scenes.retain(|s| s.id != id);
        self.profile.prune_orphan_sources();
        if self.engine.preview_scene_id == id {
            if let Some(first) = self.profile.scenes.first() {
                self.engine.preview_scene_id = first.id.clone();
            }
        }
        if self.engine.program_scene_id == id {
            if let Some(first) = self.profile.scenes.first() {
                self.engine.program_scene_id = first.id.clone();
            }
        }
        self.commit_profile("Remove Scene");
        Ok(())
    }

    pub fn editor_scene_id(&self) -> String {
        self.engine.preview_scene_id.clone()
    }

    fn resolve_editor_scene(&self) -> Result<String, String> {
        let scene_id = self.editor_scene_id();
        if self.profile.scene(&scene_id).is_some() {
            Ok(scene_id)
        } else if let Some(first) = self.profile.scenes.first() {
            Ok(first.id.clone())
        } else {
            Err("No scene available".to_string())
        }
    }

    pub fn add_source_to_preview_scene(
        &mut self,
        kind: SourceKind,
        name: &str,
    ) -> Result<String, String> {
        let scene_id = self.resolve_editor_scene()?;
        let id = next_id("src");
        let source = SourceConfig::new(id.clone(), name.to_string(), kind.clone());
        let placement = SourcePlacement::new(
            id.clone(),
            &kind,
            self.profile.canvas.width,
            self.profile.canvas.height,
        );
        self.profile.sources.push(source);
        if let Some(scene) = self.profile.scene_mut(&scene_id) {
            scene.placements.push(placement);
        }
        match &kind {
            SourceKind::Media { .. } => {
                let channel_id = next_id("audio");
                self.profile.audio_channels.push(AudioChannelConfig::new(
                    channel_id,
                    name.to_string(),
                    AudioChannelKind::Media,
                    None,
                    Some(id.clone()),
                ));
            }
            SourceKind::Browser { .. } => self.profile.ensure_browser_channel(),
            SourceKind::AudioInput { .. } | SourceKind::AudioOutput { .. } => {
                let channel_id = next_id("audio");
                let channel_kind = if matches!(kind, SourceKind::AudioInput { .. }) {
                    AudioChannelKind::AudioInput
                } else {
                    AudioChannelKind::AudioOutput
                };
                self.profile.audio_channels.push(AudioChannelConfig::new(
                    channel_id,
                    name.to_string(),
                    channel_kind,
                    None,
                    Some(id.clone()),
                ));
            }
            _ => {}
        }
        self.selected_source_id = Some(id.clone());
        self.commit_profile("Add Source");
        log::info!("source added: {name} ({id}) in scene {scene_id}");
        Ok(id)
    }

    pub fn add_existing_source_to_preview_scene(&mut self, source_id: &str) -> Result<(), String> {
        let scene_id = self.resolve_editor_scene()?;
        let Some(source) = self.profile.source(source_id).cloned() else {
            return Err("Source not found".to_string());
        };
        if self.profile.scene_has_source(&scene_id, source_id) {
            return Err("Source is already in this scene".to_string());
        }
        let placement = SourcePlacement::new(
            source.id,
            &source.kind,
            self.profile.canvas.width,
            self.profile.canvas.height,
        );
        if let Some(scene) = self.profile.scene_mut(&scene_id) {
            scene.placements.push(placement);
        }
        self.selected_source_id = Some(source_id.to_string());
        self.commit_profile("Add Source to Scene");
        log::info!(
            "source added to scene: {} ({source_id}) in scene {scene_id}",
            source.name
        );
        Ok(())
    }

    pub fn remove_source(&mut self, source_id: &str) {
        let scene_id = self.editor_scene_id();
        self.profile.remove_placement(&scene_id, source_id);
        if self.selected_source_id.as_deref() == Some(source_id) {
            self.selected_source_id = None;
        }
        self.commit_profile("Remove Source");
    }

    pub fn add_filter_to_channel(&mut self, channel_id: &str, filter: FilterConfig) {
        let label = format!("Add {}", filter.kind_name());
        if let Some(ch) = self
            .profile
            .audio_channels
            .iter_mut()
            .find(|c| c.id == channel_id)
        {
            ch.filters.push(filter);
            self.commit_profile(&label);
        }
    }

    pub fn list_audio_sources(&self) -> (Vec<AudioDevice>, Vec<AudioDevice>) {
        let sources = devices::list_sources();
        let sinks = devices::list_sinks();
        (sources, sinks)
    }

    pub fn list_cameras(&self) -> Vec<(u32, String, String, String)> {
        camerino_capture::pw::list_video_sources()
            .into_iter()
            .map(|n| {
                (
                    n.id,
                    n.name_string(),
                    n.description_string(),
                    n.path_string(),
                )
            })
            .collect()
    }

    pub fn probe_media(path: &str) -> Option<(u32, u32)> {
        probe_video_size(path)
    }

    fn scene_change_is_pending(&self, name: &str) -> bool {
        self.engine.pending_scene_id().is_some_and(|id| {
            self.profile
                .scene(id)
                .is_some_and(|scene| scene.name == name)
        })
    }

    pub fn status_json(&self) -> serde_json::Value {
        let rec_elapsed = self
            .engine
            .recording
            .as_ref()
            .map(|h| h.elapsed().as_millis() as u64)
            .unwrap_or(0);
        let stream_elapsed = self
            .engine
            .stream
            .as_ref()
            .map(|h| h.elapsed().as_millis() as u64)
            .unwrap_or(0);
        let stream_state = match self.engine.stream.as_ref() {
            None => "idle",
            Some(h) if h.is_reconnecting() => "reconnecting",
            Some(_) => "live",
        };
        let stream_bitrate_kbps = self
            .engine
            .stream
            .as_ref()
            .map(|h| h.bitrate_kbps())
            .unwrap_or(0);
        let rec_file = self.engine.recording.as_ref().map(|h| match &h.kind {
            camerino_output::output::OutputKind::Recording { path } => path.display().to_string(),
        });
        let preview_name = self
            .profile
            .scene(&self.engine.preview_scene_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let program_name = self
            .profile
            .scene(&self.engine.program_scene_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let pending_scene_id = self.engine.pending_scene_id().map(str::to_string);
        let pending_scene = pending_scene_id
            .as_ref()
            .and_then(|id| self.profile.scene(id))
            .map(|scene| scene.name.clone());
        let want_tray = should_show_tray(
            self.global.tray.always,
            self.has_window,
            self.window_visible,
            &self.global.on_window_close,
            self.started_headless,
            self.global.tray.headless,
        );
        serde_json::json!({
            "pid": std::process::id(),
            "instance": if self.has_window && self.window_visible { "gui" } else { "background" },
            "started_headless": self.started_headless,
            "profile": self.profile_name,
            "recording": self.engine.recording.is_some(),
            "recording_paused": self.engine.recording.as_ref().map(|h| h.is_paused()).unwrap_or(false),
            "recording_elapsed_ms": rec_elapsed,
            "recording_file": rec_file,
            "streaming": self.engine.stream.is_some(),
            "stream_state": stream_state,
            "stream_bitrate_kbps": stream_bitrate_kbps,
            "stream_elapsed_ms": stream_elapsed,
            "studio_mode": self.profile.studio_mode,
            "preview_scene": preview_name,
            "program_scene": program_name,
            "pending_scene": pending_scene,
            "pending_scene_id": pending_scene_id,
            "window_visible": self.window_visible,
            "tray_visible": want_tray,
        })
    }

    pub fn show_window(app_rc: &Rc<RefCell<App>>) {
        let gui = app_rc.borrow().gui.clone();
        let Some(gui) = gui else {
            return;
        };
        if !gui.is_built() {
            // Building the UI must not hold a borrow on App.
            gui.build(app_rc);
            app_rc.borrow_mut().has_window = true;
        }
        app_rc.borrow_mut().window_visible = true;
        gui.present();
    }

    pub fn push_web_event(&mut self, level: &str, message: &str) {
        self.web_event_seq = self.web_event_seq.wrapping_add(1);
        self.web_revision = self.web_revision.wrapping_add(1);
        self.web_events.push_back(serde_json::json!({
            "id": self.web_event_seq,
            "level": level,
            "message": message,
        }));
        while self.web_events.len() > 20 {
            self.web_events.pop_front();
        }
    }

    pub fn web_state_json(&self) -> serde_json::Value {
        let has_browser_source = self
            .profile
            .sources
            .iter()
            .any(|source| matches!(source.kind, SourceKind::Browser { .. }));
        let pending_scene_id = self.engine.pending_scene_id();
        let scenes: Vec<serde_json::Value> = self
            .profile
            .scenes
            .iter()
            .map(|scene| {
                serde_json::json!({
                    "id": scene.id,
                    "name": scene.name,
                    "preview": scene.id == self.engine.preview_scene_id,
                    "program": scene.id == self.engine.program_scene_id,
                    "pending": pending_scene_id == Some(scene.id.as_str()),
                })
            })
            .collect();
        let audio_channels: Vec<serde_json::Value> = self
            .profile
            .audio_channels
            .iter()
            .filter(|channel| {
                !(matches!(channel.kind, AudioChannelKind::Browser) && !has_browser_source)
            })
            .map(|channel| {
                serde_json::json!({
                    "id": channel.id,
                    "name": channel.name,
                    "kind": serde_json::to_value(channel.kind).unwrap_or(serde_json::Value::Null),
                    "muted": channel.muted,
                    "volume": channel.volume,
                    "active_in_program": self.engine.audio.channel_active_in_program(&channel.id),
                })
            })
            .collect();
        let mut state = self.status_json();
        if let Some(obj) = state.as_object_mut() {
            obj.insert("revision".into(), serde_json::json!(self.web_revision));
            obj.insert(
                "events".into(),
                serde_json::json!(self.web_events.iter().cloned().collect::<Vec<_>>()),
            );
            obj.insert("scenes".into(), serde_json::json!(scenes));
            obj.insert(
                "preview_scene_id".into(),
                serde_json::json!(self.engine.preview_scene_id),
            );
            obj.insert(
                "program_scene_id".into(),
                serde_json::json!(self.engine.program_scene_id),
            );
            obj.insert(
                "profiles".into(),
                serde_json::json!(config::list_profiles()),
            );
            obj.insert("audio_channels".into(), serde_json::json!(audio_channels));
            obj.insert(
                "transition_selected".into(),
                serde_json::json!(self.profile.transitions.selected),
            );
            obj.insert(
                "confirm_stream_start".into(),
                serde_json::json!(self.global.confirm_stream_start),
            );
            obj.insert(
                "confirm_stream_stop".into(),
                serde_json::json!(self.global.confirm_stream_stop),
            );
            obj.insert(
                "transition_active".into(),
                serde_json::json!(self.engine.transition_active()),
            );
            obj.insert(
                "auth_required".into(),
                serde_json::json!(self
                    .web
                    .as_ref()
                    .map(|server| server.auth_required())
                    .unwrap_or_else(|| !self.global.web.is_loopback())),
            );
            obj.insert(
                "web_enabled".into(),
                serde_json::json!(self.global.web.enabled),
            );
            obj.insert(
                "preview_enabled".into(),
                serde_json::json!(self
                    .web
                    .as_ref()
                    .map(|server| server.preview_enabled())
                    .unwrap_or_else(|| self.global.web.clamped().preview_enabled)),
            );
            obj.insert("web_error".into(), serde_json::json!(self.web_error));
            obj.insert(
                "viewer_count".into(),
                serde_json::json!(self
                    .web
                    .as_ref()
                    .map(|server| server.viewer_count())
                    .unwrap_or(0)),
            );
            obj.insert(
                "max_viewers".into(),
                serde_json::json!(self.global.web.clamped().max_viewers),
            );
        }
        state
    }

    pub fn regenerate_web_token(&mut self) -> Result<String, String> {
        if let Some(server) = self.web.as_ref() {
            server.regenerate_token()
        } else {
            crate::web::regenerate_token_file()
        }
    }

    pub fn do_stream_action_web(&mut self, action: &str) -> Result<String, String> {
        let action = if action.is_empty() { "toggle" } else { action };
        if self.gui.as_ref().is_some_and(|gui| gui.confirmation_open()) {
            return Err("A confirmation dialog is already open".to_string());
        }
        let start = |app: &mut App| -> Result<String, String> {
            if app.engine.stream.is_some() {
                return Err("Already streaming".to_string());
            }
            if app.profile.stream.url.trim().is_empty() {
                return Err("Stream URL is not configured".to_string());
            }
            app.start_stream_now()
        };
        let stop = |app: &mut App| -> Result<String, String> {
            if app.engine.stream.is_none() {
                return Err("Not streaming".to_string());
            }
            app.stop_stream_now()
        };
        match action {
            "start" => start(self),
            "stop" => stop(self),
            "toggle" => {
                if self.engine.stream.is_some() {
                    stop(self)
                } else {
                    start(self)
                }
            }
            other => Err(format!(
                "Unknown streaming action '{other}' (use start, stop or toggle)"
            )),
        }
    }

    pub fn handle_web_action(&mut self, endpoint: &str, body: serde_json::Value) -> Response {
        let response = self.dispatch_web_action(endpoint, &body);
        self.web_revision = self.web_revision.wrapping_add(1);
        response
    }

    fn dispatch_web_action(&mut self, endpoint: &str, body: &serde_json::Value) -> Response {
        let result: Result<String, String> = match endpoint {
            "/api/record" => {
                let action = body
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("toggle")
                    .to_string();
                self.do_record_action(&action)
            }
            "/api/stream" => {
                let action = body
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("toggle")
                    .to_string();
                self.do_stream_action_web(&action)
            }
            "/api/scene" => {
                let Some(target) = body.get("target").and_then(|v| v.as_str()) else {
                    return Response::err("Missing scene target");
                };
                let cut = body.get("cut").and_then(|v| v.as_bool()).unwrap_or(false);
                match self.engine.scene_change(target, cut) {
                    Ok(name) => {
                        self.profile_rev = self.profile_rev.wrapping_add(1);
                        if self.scene_change_is_pending(&name) {
                            Ok(format!("Scene change pending: {name}"))
                        } else {
                            Ok(format!("Scene: {name}"))
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            "/api/studio-mode" => {
                let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) else {
                    return Response::err("Missing enabled flag");
                };
                if self.engine.transition_active() {
                    Err("Cannot change Studio Mode during a transition".to_string())
                } else if self.engine.scene_change_pending() {
                    Err("Cannot change Studio Mode while a scene change is pending".to_string())
                } else {
                    if self.profile.studio_mode != enabled {
                        self.profile.studio_mode = enabled;
                        self.commit_profile_raw();
                    }
                    Ok(format!(
                        "Studio Mode {}",
                        if enabled { "enabled" } else { "disabled" }
                    ))
                }
            }
            "/api/studio/preview" => {
                if !self.profile.studio_mode {
                    return Response::err("Studio Mode is not enabled");
                }
                let Some(target) = body.get("scene").and_then(|v| v.as_str()) else {
                    return Response::err("Missing scene");
                };
                let Some(scene) = self
                    .profile
                    .scenes
                    .iter()
                    .find(|scene| scene.id == target || scene.name == target)
                    .cloned()
                else {
                    return Response::err("Scene not found");
                };
                self.history.break_coalesce();
                match self.engine.select_scene_preview(&scene.id) {
                    Ok(()) => {
                        self.profile_rev = self.profile_rev.wrapping_add(1);
                        if self.scene_change_is_pending(&scene.name) {
                            Ok(format!("Scene change pending: {}", scene.name))
                        } else {
                            Ok(format!("Preview scene: {}", scene.name))
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            "/api/studio/take" => {
                if !self.profile.studio_mode {
                    return Response::err("Studio Mode is not enabled");
                }
                self.history.break_coalesce();
                match self.engine.take_transition() {
                    Ok(()) => {
                        self.profile_rev = self.profile_rev.wrapping_add(1);
                        let preview_name = self
                            .profile
                            .scene(&self.engine.preview_scene_id)
                            .map(|scene| scene.name.clone())
                            .unwrap_or_default();
                        if self.scene_change_is_pending(&preview_name) {
                            Ok(format!("Scene change pending: {preview_name}"))
                        } else {
                            Ok("Take started".to_string())
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            "/api/studio/cut" => {
                if !self.profile.studio_mode {
                    return Response::err("Studio Mode is not enabled");
                }
                self.history.break_coalesce();
                if let Err(e) = self.engine.cut_to_preview() {
                    return Response::err(e);
                }
                self.profile_rev = self.profile_rev.wrapping_add(1);
                let preview_name = self
                    .profile
                    .scene(&self.engine.preview_scene_id)
                    .map(|scene| scene.name.clone())
                    .unwrap_or_default();
                if self.scene_change_is_pending(&preview_name) {
                    Ok(format!("Scene change pending: {preview_name}"))
                } else {
                    let name = self
                        .profile
                        .scene(&self.engine.program_scene_id)
                        .map(|scene| scene.name.clone())
                        .unwrap_or_default();
                    Ok(format!("Program scene: {name}"))
                }
            }
            "/api/profile" => {
                let Some(name) = body.get("name").and_then(|v| v.as_str()) else {
                    return Response::err("Missing profile name");
                };
                self.switch_profile(name)
            }
            "/api/audio/channel" => {
                let Some(id) = body.get("id").and_then(|v| v.as_str()) else {
                    return Response::err("Missing audio channel id");
                };
                let muted = body.get("muted").and_then(|v| v.as_bool());
                let volume = body.get("volume").and_then(|v| v.as_f64());
                if muted.is_none() && volume.is_none() {
                    return Response::err("No channel changes requested");
                }
                if let Some(volume) = volume {
                    if !volume.is_finite() {
                        return Response::err("Invalid channel volume");
                    }
                }
                let Some(channel) = self
                    .profile
                    .audio_channels
                    .iter_mut()
                    .find(|channel| channel.id == id)
                else {
                    return Response::err("Audio channel not found");
                };
                if let Some(muted) = muted {
                    channel.muted = muted;
                }
                if let Some(volume) = volume {
                    channel.volume = (volume as f32).clamp(0.0, 1.0);
                }
                if volume.is_some() {
                    let key = format!("channel-volume:{id}");
                    self.apply_live("Change Channel Volume", Some(&key));
                } else {
                    self.apply_live("Toggle Channel Mute", None);
                }
                Ok("Audio channel updated".to_string())
            }
            "/api/quit" => {
                let confirmed = body
                    .get("confirmed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let recording = self.engine.recording.is_some();
                let streaming = self.engine.stream.is_some();
                if confirmed {
                    self.shutdown();
                    Ok("Camerino stopped".to_string())
                } else {
                    return Response {
                        ok: false,
                        message: Some("Quit confirmation required".to_string()),
                        data: Some(serde_json::json!({
                            "recording": recording,
                            "streaming": streaming,
                        })),
                    };
                }
            }
            "/api/show" => Ok("Window shown".to_string()),
            other => Err(format!("Unknown API endpoint: {other}")),
        };
        match result {
            Ok(message) => Response::ok(message),
            Err(message) => Response::err(message),
        }
    }

    pub fn hide_window(&mut self) {
        self.history.break_coalesce();
        if let Some(gui) = self.gui.as_ref() {
            gui.cancel_confirmation();
            gui.hide();
        }
        self.window_visible = false;
    }

    pub fn shutdown(&mut self) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        if let Some(gui) = self.gui.as_ref() {
            gui.cancel_confirmation();
        }
        if self.engine.recording.is_some() {
            let _ = self.engine.stop_recording();
        }
        if self.engine.stream.is_some() {
            let _ = self.engine.stop_stream();
        }
        self.tray.shutdown();
        if let Some(id) = self.browser_sink_module.take() {
            devices::unload_module(&id);
        }
        if let Some(server) = self.web.as_ref() {
            server.shutdown();
        }
        if let Some(gui) = self.gui.as_ref() {
            gui.quit();
        }
        log::info!("Camerino stopped");
    }

    pub fn update_tray(&mut self) {
        let want_visible = should_show_tray(
            self.global.tray.always,
            self.has_window,
            self.window_visible,
            &self.global.on_window_close,
            self.started_headless,
            self.global.tray.headless,
        );
        let state = TrayState {
            recording: self.engine.recording.is_some(),
            streaming: self.engine.stream.is_some(),
            stream_reconnecting: self
                .engine
                .stream
                .as_ref()
                .map(|h| h.is_reconnecting())
                .unwrap_or(false),
            recording_time: fmt_duration(
                self.engine
                    .recording
                    .as_ref()
                    .map(|h| h.elapsed())
                    .unwrap_or(Duration::ZERO),
            ),
            streaming_time: fmt_duration(
                self.engine
                    .stream
                    .as_ref()
                    .map(|h| h.elapsed())
                    .unwrap_or(Duration::ZERO),
            ),
        };
        self.tray.set_state(want_visible, state);
    }

    pub fn handle_request(app_rc: &Rc<RefCell<App>>, req: Request) -> Response {
        match req {
            Request::Show => {
                App::show_window(app_rc);
                Response::ok("Window shown")
            }
            Request::Quit { confirmed } => {
                let active = {
                    let app = app_rc.borrow();
                    app.engine.recording.is_some() || app.engine.stream.is_some()
                };
                if confirmed || !active {
                    {
                        let mut app = app_rc.borrow_mut();
                        app.shutdown();
                    }
                    Response::ok("Camerino stopped")
                } else {
                    match request_quit(app_rc, None) {
                        Ok(()) => Response::ok("Quit confirmation requested"),
                        Err(e) => Response::err(e),
                    }
                }
            }
            Request::Status => {
                let app = app_rc.borrow();
                Response::ok_data("ok", app.status_json())
            }
            Request::Record { action } => {
                let result = { app_rc.borrow_mut().do_record_action(&action) };
                match result {
                    Ok(msg) => Response::ok(msg),
                    Err(e) => Response::err(e),
                }
            }
            Request::Stream { action } => match request_stream_action(app_rc, &action, None) {
                Ok(()) => Response::ok("Stream request handled"),
                Err(e) => Response::err(e),
            },
            Request::Scene { target, cut } => {
                let (result, pending) = {
                    let mut app = app_rc.borrow_mut();
                    let result = app.engine.scene_change(&target, cut);
                    let pending = result
                        .as_ref()
                        .ok()
                        .is_some_and(|name| app.scene_change_is_pending(name));
                    (result, pending)
                };
                match result {
                    Ok(name) => {
                        let mut app = app_rc.borrow_mut();
                        app.profile_rev = app.profile_rev.wrapping_add(1);
                        if pending {
                            log::info!("scene change pending: {name}");
                            Response::ok(format!("Scene change pending: {name}"))
                        } else {
                            notify("Scene changed", &name);
                            Response::ok(format!("Scene: {name}"))
                        }
                    }
                    Err(e) => Response::err(e),
                }
            }
            Request::ProfileSwitch { name } => {
                let result = { app_rc.borrow_mut().switch_profile(&name) };
                match result {
                    Ok(msg) => Response::ok(msg),
                    Err(e) => Response::err(e),
                }
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(id) = self.browser_sink_module.take() {
            devices::unload_module(&id);
        }
    }
}

pub fn finish_confirmation_reply(
    reply: Option<SyncSender<Response>>,
    result: Result<String, String>,
) -> Result<(), String> {
    match reply {
        Some(tx) => {
            let resp = match result {
                Ok(msg) => Response::ok(msg),
                Err(e) => Response::err(e),
            };
            let _ = tx.send(resp);
            Ok(())
        }
        None => result.map(|_| ()),
    }
}

pub fn report_ui_error(app_rc: &Rc<RefCell<App>>, msg: &str) {
    let gui = app_rc.borrow().gui.clone();
    if !gui.is_some_and(|gui| gui.toast(msg)) {
        notify("Camerino error", msg);
    }
}

#[allow(clippy::too_many_arguments)]
fn show_confirmation(
    app_rc: &Rc<RefCell<App>>,
    action: PendingConfirmAction,
    heading: &str,
    body: String,
    confirm_label: &str,
    destructive: bool,
    reply: Option<SyncSender<Response>>,
) -> Result<(), String> {
    let is_quit = action == PendingConfirmAction::Quit;
    let gui = app_rc.borrow().gui.clone();
    let shown = gui.is_some_and(|gui| {
        gui.confirm_action(
            app_rc,
            action,
            heading,
            body,
            confirm_label,
            destructive,
            reply.clone(),
        )
    });
    if shown {
        return Ok(());
    }
    let data = if is_quit {
        let app = app_rc.borrow();
        Some(serde_json::json!({
            "recording": app.engine.recording.is_some(),
            "streaming": app.engine.stream.is_some(),
        }))
    } else {
        None
    };
    let resp = Response {
        ok: false,
        message: Some(WINDOW_UNAVAILABLE_ERROR.to_string()),
        data,
    };
    match reply {
        Some(tx) => {
            let _ = tx.send(resp);
            Ok(())
        }
        None => Err(WINDOW_UNAVAILABLE_ERROR.to_string()),
    }
}

fn should_auto_start_recording(record_while_streaming: bool, recording_active: bool) -> bool {
    record_while_streaming && !recording_active
}

fn should_stop_auto_recording(
    auto_started: bool,
    keep_recording: bool,
    recording_active: bool,
) -> bool {
    auto_started && !keep_recording && recording_active
}

fn stream_start_confirm_body(profile_name: &str, url: &str, recording_starts: bool) -> String {
    let mut body = format!("Stream profile \"{profile_name}\" to {url}?");
    if recording_starts {
        body.push_str("\n\nA recording will start automatically with the stream.");
    }
    body
}

fn stream_stop_confirm_body(
    profile_name: &str,
    url: &str,
    auto_recording_active: bool,
    keep_recording: bool,
) -> String {
    let mut body = format!("Stop streaming profile \"{profile_name}\" to {url}?");
    if auto_recording_active {
        if keep_recording {
            body.push_str(
                "\n\nThe recording started with this stream will continue after streaming stops.",
            );
        } else {
            body.push_str("\n\nThe recording started with this stream will also stop.");
        }
    }
    body
}

pub fn remove_scene_confirm_body(profile: &Profile, scene_id: &str) -> String {
    let name = profile
        .scene(scene_id)
        .map(|scene| scene.name.as_str())
        .unwrap_or(scene_id);
    let mut body = format!("Remove \"{name}\"?");
    let prunes_sources = profile.sources.iter().any(|source| {
        profile.scene_has_source(scene_id, &source.id)
            && profile.source_scene_count(&source.id) == 1
    });
    if prunes_sources {
        body.push_str(" Sources used only by this scene will also be removed.");
    }
    body
}

pub fn remove_source_confirm_body(profile: &Profile, source_id: &str) -> String {
    let name = profile
        .source(source_id)
        .map(|source| source.name.as_str())
        .unwrap_or(source_id);
    if profile.source_scene_count(source_id) <= 1 {
        format!(
            "Remove \"{name}\"? It is only used by this scene, so the source and its audio channels will also be removed."
        )
    } else {
        format!("Remove \"{name}\" from this scene?")
    }
}

pub fn request_remove_scene(app_rc: &Rc<RefCell<App>>, scene_id: &str) -> Result<(), String> {
    let body = {
        let app = app_rc.borrow();
        if app.gui.as_ref().is_some_and(|gui| gui.confirmation_open()) {
            return Err("A confirmation dialog is already open".to_string());
        }
        if app.profile.scenes.len() <= 1 {
            return Err("At least one scene is required".to_string());
        }
        if app.profile.scene(scene_id).is_none() {
            return Err("Scene not found".to_string());
        }
        remove_scene_confirm_body(&app.profile, scene_id)
    };
    show_confirmation(
        app_rc,
        PendingConfirmAction::RemoveScene(scene_id.to_string()),
        "Remove scene?",
        body,
        "Remove",
        true,
        None,
    )
}

pub fn request_remove_source(app_rc: &Rc<RefCell<App>>, source_id: &str) -> Result<(), String> {
    let body = {
        let app = app_rc.borrow();
        if app.gui.as_ref().is_some_and(|gui| gui.confirmation_open()) {
            return Err("A confirmation dialog is already open".to_string());
        }
        if app.profile.source(source_id).is_none() {
            return Err("Source not found".to_string());
        }
        remove_source_confirm_body(&app.profile, source_id)
    };
    show_confirmation(
        app_rc,
        PendingConfirmAction::RemoveSource(source_id.to_string()),
        "Remove source?",
        body,
        "Remove",
        true,
        None,
    )
}

fn request_stream_start(
    app_rc: &Rc<RefCell<App>>,
    reply: Option<SyncSender<Response>>,
) -> Result<(), String> {
    let confirm = {
        let app = app_rc.borrow();
        if app.gui.as_ref().is_some_and(|gui| gui.confirmation_open()) {
            return finish_confirmation_reply(
                reply,
                Err("A confirmation dialog is already open".to_string()),
            );
        }
        if app.engine.stream.is_some() {
            return finish_confirmation_reply(reply, Err("Already streaming".to_string()));
        }
        let url = app.profile.stream.url.trim().to_string();
        if url.is_empty() {
            return finish_confirmation_reply(
                reply,
                Err("Stream URL is not configured".to_string()),
            );
        }
        if app.global.confirm_stream_start {
            let recording_starts = should_auto_start_recording(
                app.profile.recording.record_while_streaming,
                app.engine.recording.is_some(),
            );
            Some(stream_start_confirm_body(
                &app.profile_name,
                &url,
                recording_starts,
            ))
        } else {
            drop(app);
            let res = app_rc.borrow_mut().start_stream_now();
            return finish_confirmation_reply(reply, res);
        }
    };
    let Some(body) = confirm else {
        return Ok(());
    };
    show_confirmation(
        app_rc,
        PendingConfirmAction::StartStream,
        "Start streaming?",
        body,
        "Start Streaming",
        false,
        reply,
    )
}

fn request_stream_stop(
    app_rc: &Rc<RefCell<App>>,
    reply: Option<SyncSender<Response>>,
) -> Result<(), String> {
    let confirm = {
        let app = app_rc.borrow();
        if app.gui.as_ref().is_some_and(|gui| gui.confirmation_open()) {
            return finish_confirmation_reply(
                reply,
                Err("A confirmation dialog is already open".to_string()),
            );
        }
        if app.engine.stream.is_none() {
            return finish_confirmation_reply(reply, Err("Not streaming".to_string()));
        }
        if app.global.confirm_stream_stop {
            let auto_recording_active =
                app.recording_started_by_stream && app.engine.recording.is_some();
            Some(stream_stop_confirm_body(
                &app.profile_name,
                app.profile.stream.url.trim(),
                auto_recording_active,
                app.profile.recording.keep_recording_after_stream,
            ))
        } else {
            drop(app);
            let res = app_rc.borrow_mut().stop_stream_now();
            return finish_confirmation_reply(reply, res);
        }
    };
    let Some(body) = confirm else {
        return Ok(());
    };
    show_confirmation(
        app_rc,
        PendingConfirmAction::StopStream,
        "Stop streaming?",
        body,
        "Stop Streaming",
        true,
        reply,
    )
}

pub fn request_stream_action(
    app_rc: &Rc<RefCell<App>>,
    action: &str,
    reply: Option<SyncSender<Response>>,
) -> Result<(), String> {
    let action = if action.is_empty() { "toggle" } else { action };
    match action {
        "start" => request_stream_start(app_rc, reply),
        "stop" => request_stream_stop(app_rc, reply),
        "toggle" => {
            let streaming = app_rc.borrow().engine.stream.is_some();
            if streaming {
                request_stream_stop(app_rc, reply)
            } else {
                request_stream_start(app_rc, reply)
            }
        }
        other => finish_confirmation_reply(
            reply,
            Err(format!(
                "Unknown streaming action '{other}' (use start, stop or toggle)"
            )),
        ),
    }
}

pub fn quit_confirm_body(recording: bool, streaming: bool) -> String {
    match (recording, streaming) {
        (true, true) => {
            "Recording and streaming are in progress. Quitting will stop both and finalize the recording."
                .to_string()
        }
        (true, false) => {
            "Recording is in progress. Quitting will stop it and finalize the recording."
                .to_string()
        }
        (false, true) => "Streaming is in progress. Quitting will stop it.".to_string(),
        (false, false) => String::new(),
    }
}

pub fn quit_prompt_text(recording: bool, streaming: bool) -> String {
    let status = match (recording, streaming) {
        (true, true) => "Recording and streaming are in progress.",
        (true, false) => "Recording is in progress.",
        (false, true) => "Streaming is in progress.",
        (false, false) => "Camerino has active outputs.",
    };
    format!("{status} Quit anyway? [y/N] ")
}

pub fn request_quit(
    app_rc: &Rc<RefCell<App>>,
    reply: Option<SyncSender<Response>>,
) -> Result<(), String> {
    let (recording, streaming, pending_action) = {
        let app = app_rc.borrow();
        (
            app.engine.recording.is_some(),
            app.engine.stream.is_some(),
            app.gui.as_ref().and_then(|gui| gui.confirmation_action()),
        )
    };
    if !recording && !streaming {
        {
            let mut app = app_rc.borrow_mut();
            app.shutdown();
        }
        return finish_confirmation_reply(reply, Ok("Camerino stopped".to_string()));
    }
    match pending_action {
        Some(PendingConfirmAction::Quit) => {
            if reply.is_some() {
                return finish_confirmation_reply(
                    reply,
                    Err("A confirmation dialog is already open".to_string()),
                );
            }
            return Ok(());
        }
        Some(_) => {
            if let Some(gui) = app_rc.borrow().gui.clone() {
                gui.cancel_confirmation();
            }
        }
        None => {}
    }
    show_confirmation(
        app_rc,
        PendingConfirmAction::Quit,
        "Quit Camerino?",
        quit_confirm_body(recording, streaming),
        "Quit",
        true,
        reply,
    )
}

fn should_show_tray(
    always: bool,
    has_window: bool,
    window_visible: bool,
    on_window_close: &WindowClose,
    started_headless: bool,
    headless_tray: bool,
) -> bool {
    if always {
        return true;
    }
    if has_window {
        !window_visible && *on_window_close == WindowClose::Background
    } else {
        started_headless && headless_tray
    }
}

pub fn fmt_duration(d: Duration) -> String {
    let total = d.as_secs();
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn handle_tray_actions(app_rc: &Rc<RefCell<App>>) {
    let actions = {
        let app = app_rc.borrow();
        app.tray.poll_actions()
    };
    for action in actions {
        match action {
            TrayAction::Open => App::show_window(app_rc),
            TrayAction::ToggleRecord => {
                let _ = App::handle_request(
                    app_rc,
                    Request::Record {
                        action: "toggle".into(),
                    },
                );
            }
            TrayAction::ToggleStream => {
                if let Err(e) = request_stream_action(app_rc, "toggle", None) {
                    notify("Camerino error", &e);
                }
            }
            TrayAction::Quit => {
                if let Err(e) = request_quit(app_rc, None) {
                    notify("Camerino error", &e);
                }
            }
        }
    }
}

pub fn process_control_requests(app_rc: &Rc<RefCell<App>>) {
    let incoming = {
        let app = app_rc.borrow();
        app.server.drain()
    };
    for item in incoming {
        match item.request {
            Request::Stream { action } => {
                let _ = request_stream_action(app_rc, &action, Some(item.reply));
            }
            Request::Quit { confirmed } => {
                if confirmed {
                    let resp = App::handle_request(app_rc, Request::Quit { confirmed: true });
                    let _ = item.reply.send(resp);
                } else {
                    let _ = request_quit(app_rc, Some(item.reply));
                }
            }
            request => {
                let resp = App::handle_request(app_rc, request);
                let _ = item.reply.send(resp);
            }
        }
    }
    crate::web::tick(app_rc);
}

/// Helper used by the GUI Preferences dialog to know whether canvas/output settings are locked.
pub fn outputs_active(app_rc: &Rc<RefCell<App>>) -> bool {
    app_rc.borrow().engine.has_active_outputs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_name_validation_trims_and_rejects_duplicates() {
        let profile = Profile {
            scenes: vec![
                SceneConfig::new("scene-1", "Scene 1"),
                SceneConfig::new("scene-2", "Scene 2"),
            ],
            ..Profile::default()
        };
        assert_eq!(
            validate_scene_name(&profile, None, "  Scene 3  "),
            Ok("Scene 3".to_string())
        );
        assert!(validate_scene_name(&profile, None, "   ").is_err());
        assert!(validate_scene_name(&profile, None, "Scene 2").is_err());
        assert_eq!(
            validate_scene_name(&profile, Some("scene-2"), " Scene 2 "),
            Ok("Scene 2".to_string())
        );
    }

    #[test]
    fn duplicate_scene_copies_placements_and_shares_sources() {
        let mut profile = Profile {
            scenes: vec![
                SceneConfig::new("scene-1", "Scene 1"),
                SceneConfig::new("scene-3", "Scene 3"),
            ],
            ..Profile::default()
        };
        let kind = SourceKind::SolidColor {
            color: "#ffffff".into(),
        };
        profile
            .sources
            .push(SourceConfig::new("src-1", "Color", kind.clone()));
        profile.scenes[0]
            .placements
            .push(SourcePlacement::new("src-1", &kind, 1920, 1080));

        let new_id = insert_duplicate_scene(&mut profile, "scene-1", "Scene 1 2").unwrap();
        let ids: Vec<&str> = profile.scenes.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["scene-1", new_id.as_str(), "scene-3"]);
        assert_eq!(profile.scene(&new_id).unwrap().name, "Scene 1 2");
        assert_eq!(
            profile.scene(&new_id).unwrap().placements,
            profile.scene("scene-1").unwrap().placements
        );
        assert_eq!(profile.sources.len(), 1);
        assert_eq!(profile.audio_channels.len(), 0);
        assert_eq!(profile.source_scene_count("src-1"), 2);

        assert!(insert_duplicate_scene(&mut profile, "scene-1", "Scene 1").is_err());
        assert_eq!(profile.scenes.len(), 3);
    }

    #[test]
    fn move_scene_swaps_neighbors_and_ignores_edges() {
        let mut profile = Profile {
            scenes: vec![
                SceneConfig::new("scene-1", "Scene 1"),
                SceneConfig::new("scene-2", "Scene 2"),
                SceneConfig::new("scene-3", "Scene 3"),
            ],
            ..Profile::default()
        };
        let ids = |profile: &Profile| -> Vec<String> {
            profile.scenes.iter().map(|s| s.id.clone()).collect()
        };

        assert!(move_scene_in(&mut profile, "scene-3", true));
        assert_eq!(ids(&profile), vec!["scene-1", "scene-3", "scene-2"]);
        assert!(move_scene_in(&mut profile, "scene-3", true));
        assert_eq!(ids(&profile), vec!["scene-3", "scene-1", "scene-2"]);
        assert!(!move_scene_in(&mut profile, "scene-3", true));
        assert_eq!(ids(&profile), vec!["scene-3", "scene-1", "scene-2"]);

        assert!(!move_scene_in(&mut profile, "scene-2", false));
        assert_eq!(ids(&profile), vec!["scene-3", "scene-1", "scene-2"]);
        assert!(move_scene_in(&mut profile, "scene-3", false));
        assert_eq!(ids(&profile), vec!["scene-1", "scene-3", "scene-2"]);
        assert!(!move_scene_in(&mut profile, "missing", true));
    }

    #[test]
    fn unique_source_name_adds_suffix_only_on_collision() {
        let mut profile = Profile::default();
        assert_eq!(unique_source_name(&profile, "System Audio"), "System Audio");
        profile.sources.push(SourceConfig::new(
            "src-audio-1",
            "System Audio",
            SourceKind::AudioOutput { device: None },
        ));
        assert_eq!(
            unique_source_name(&profile, "System Audio"),
            "System Audio 2"
        );
        profile.sources.push(SourceConfig::new(
            "src-audio-2",
            "System Audio 2",
            SourceKind::AudioOutput { device: None },
        ));
        assert_eq!(
            unique_source_name(&profile, "System Audio"),
            "System Audio 3"
        );
    }

    #[test]
    fn default_scene_names_increment_without_collisions() {
        let mut profile = Profile {
            scenes: vec![SceneConfig::new("scene-1", "Scene 1")],
            ..Profile::default()
        };
        assert_eq!(
            default_duplicate_scene_name(&profile, "scene-1").as_deref(),
            Some("Scene 1 2")
        );
        assert_eq!(default_duplicate_scene_name(&profile, "missing"), None);
        assert_eq!(default_new_scene_name(&profile), "Scene 2");

        profile
            .scenes
            .push(SceneConfig::new("scene-2", "Scene 1 2"));
        assert_eq!(
            default_duplicate_scene_name(&profile, "scene-1").as_deref(),
            Some("Scene 1 3")
        );
        assert_eq!(
            default_duplicate_scene_name(&profile, "scene-2").as_deref(),
            Some("Scene 1 2 2")
        );

        let profile = Profile {
            scenes: vec![
                SceneConfig::new("custom-a", "Alpha"),
                SceneConfig::new("custom-b", "Scene 3"),
            ],
            ..Profile::default()
        };
        assert_eq!(default_new_scene_name(&profile), "Scene 4");
    }

    #[test]
    fn duration_format() {
        assert_eq!(fmt_duration(Duration::from_secs(5)), "00:05");
        assert_eq!(fmt_duration(Duration::from_secs(65)), "01:05");
        assert_eq!(fmt_duration(Duration::from_secs(3661)), "01:01:01");
    }

    #[test]
    fn automatic_stream_recording_decisions() {
        assert!(should_auto_start_recording(true, false));
        assert!(!should_auto_start_recording(false, false));
        assert!(!should_auto_start_recording(true, true));

        assert!(should_stop_auto_recording(true, false, true));
        assert!(!should_stop_auto_recording(true, true, true));
        assert!(!should_stop_auto_recording(false, false, true));
        assert!(!should_stop_auto_recording(true, false, false));
    }

    #[test]
    fn stream_confirmation_bodies_mention_automatic_recording() {
        let start_plain = stream_start_confirm_body("default", "rtmp://example/live", false);
        assert_eq!(
            start_plain,
            "Stream profile \"default\" to rtmp://example/live?"
        );
        let start_recording = stream_start_confirm_body("default", "rtmp://example/live", true);
        assert!(start_recording.contains("recording will start automatically"));

        let stop_plain = stream_stop_confirm_body("default", "rtmp://example/live", false, false);
        assert_eq!(
            stop_plain,
            "Stop streaming profile \"default\" to rtmp://example/live?"
        );
        let stop_recording =
            stream_stop_confirm_body("default", "rtmp://example/live", true, false);
        assert!(stop_recording.contains("recording started with this stream will also stop"));
        let stop_keep = stream_stop_confirm_body("default", "rtmp://example/live", true, true);
        assert!(stop_keep.contains("recording started with this stream will continue"));
    }

    #[test]
    fn quit_confirmation_bodies_and_prompts_reflect_active_outputs() {
        assert_eq!(quit_confirm_body(false, false), "");
        assert!(quit_confirm_body(true, false).contains("Recording is in progress"));
        assert!(quit_confirm_body(false, true).contains("Streaming is in progress"));
        let both = quit_confirm_body(true, true);
        assert!(both.contains("Recording and streaming are in progress"));
        assert!(both.contains("stop both and finalize the recording"));

        assert_eq!(
            quit_prompt_text(true, true),
            "Recording and streaming are in progress. Quit anyway? [y/N] "
        );
        assert_eq!(
            quit_prompt_text(true, false),
            "Recording is in progress. Quit anyway? [y/N] "
        );
        assert_eq!(
            quit_prompt_text(false, true),
            "Streaming is in progress. Quit anyway? [y/N] "
        );
        assert_eq!(
            quit_prompt_text(false, false),
            "Camerino has active outputs. Quit anyway? [y/N] "
        );
    }

    #[test]
    fn remove_confirm_bodies_describe_consequences() {
        let mut profile = Profile {
            scenes: vec![
                SceneConfig::new("scene-1", "Scene 1"),
                SceneConfig::new("scene-2", "Scene 2"),
            ],
            ..Profile::default()
        };
        let kind = SourceKind::AudioOutput { device: None };
        profile
            .sources
            .push(SourceConfig::new("src-1", "System Audio", kind.clone()));
        profile.scenes[0]
            .placements
            .push(SourcePlacement::new("src-1", &kind, 1920, 1080));

        assert_eq!(
            remove_scene_confirm_body(&profile, "scene-1"),
            "Remove \"Scene 1\"? Sources used only by this scene will also be removed."
        );
        assert_eq!(
            remove_scene_confirm_body(&profile, "scene-2"),
            "Remove \"Scene 2\"?"
        );
        assert_eq!(
            remove_source_confirm_body(&profile, "src-1"),
            "Remove \"System Audio\"? It is only used by this scene, so the source and its audio channels will also be removed."
        );

        profile.scenes[1]
            .placements
            .push(SourcePlacement::new("src-1", &kind, 1920, 1080));
        assert_eq!(
            remove_source_confirm_body(&profile, "src-1"),
            "Remove \"System Audio\" from this scene?"
        );
        assert_eq!(
            remove_scene_confirm_body(&profile, "scene-1"),
            "Remove \"Scene 1\"?"
        );
    }

    #[test]
    fn confirmation_cancelled_messages_are_action_specific() {
        assert_eq!(
            PendingConfirmAction::StartStream.cancelled_message(),
            "Stream start cancelled"
        );
        assert_eq!(
            PendingConfirmAction::StopStream.cancelled_message(),
            "Stream stop cancelled"
        );
        assert_eq!(
            PendingConfirmAction::Quit.cancelled_message(),
            "Quit cancelled"
        );
        assert_eq!(
            PendingConfirmAction::RemoveScene("scene-1".to_string()).cancelled_message(),
            "Remove scene cancelled"
        );
        assert_eq!(
            PendingConfirmAction::RemoveSource("src-1".to_string()).cancelled_message(),
            "Remove source cancelled"
        );
    }

    #[test]
    fn tray_visibility_rules() {
        assert!(should_show_tray(
            true,
            true,
            true,
            &WindowClose::Quit,
            false,
            false
        ));
        assert!(should_show_tray(
            true,
            false,
            false,
            &WindowClose::Background,
            true,
            false
        ));

        assert!(!should_show_tray(
            false,
            true,
            true,
            &WindowClose::Background,
            false,
            true
        ));
        assert!(should_show_tray(
            false,
            true,
            false,
            &WindowClose::Background,
            false,
            false
        ));
        assert!(!should_show_tray(
            false,
            true,
            false,
            &WindowClose::Quit,
            false,
            true
        ));
        assert!(should_show_tray(
            false,
            false,
            false,
            &WindowClose::Quit,
            true,
            true
        ));
        assert!(!should_show_tray(
            false,
            false,
            false,
            &WindowClose::Background,
            true,
            false
        ));
    }
}
