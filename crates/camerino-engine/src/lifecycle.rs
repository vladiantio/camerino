use super::*;

fn file_path_uri(expanded: &std::path::Path) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let raw = expanded.to_string_lossy();
    let mut uri = String::from("file://");
    for byte in raw.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(*byte as char);
            }
            other => {
                uri.push('%');
                uri.push(HEX[(other >> 4) as usize] as char);
                uri.push(HEX[(other & 0x0f) as usize] as char);
            }
        }
    }
    uri
}

fn browser_file_uri(path: &str) -> Result<String, String> {
    let expanded = camerino_model::config::expand_tilde(path);
    if !expanded.is_absolute() {
        return Err(format!("HTML file path must be absolute: {path}"));
    }
    if !expanded.is_file() {
        return Err(format!("HTML file not found: {path}"));
    }
    std::fs::File::open(&expanded).map_err(|e| format!("Failed to open HTML file {path}: {e}"))?;
    Ok(file_path_uri(&expanded))
}

impl Engine {
    pub fn new(profile: Profile, preview: PreviewConfig) -> Result<Self, String> {
        Self::new_with_clock(profile, preview, system_clock())
    }

    pub fn new_with_clock(
        profile: Profile,
        preview: PreviewConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, String> {
        Self::new_with_deps(
            profile,
            preview,
            clock,
            Box::new(RealOutputBackend::new()),
            Arc::new(PipeWireCaptureBackend),
        )
    }

    pub fn new_with_deps(
        profile: Profile,
        preview: PreviewConfig,
        clock: Arc<dyn Clock>,
        output: Box<dyn OutputBackend>,
        capture: Arc<dyn CaptureBackend>,
    ) -> Result<Self, String> {
        let render_node = std::env::var("CAMERINO_RENDER_NODE").unwrap_or_else(|_| {
            if std::path::Path::new("/dev/dri/renderD129").exists() {
                "/dev/dri/renderD129".to_string()
            } else {
                "/dev/dri/renderD128".to_string()
            }
        });
        let render_node = render_node.as_str();
        let gl = Rc::new(GlEngine::new(render_node)?);
        gl.make_current();
        let cw = profile.canvas.width.max(2);
        let ch = profile.canvas.height.max(2);
        let preview_config = preview.clamped();
        let (pw, ph) = preview_dims(cw, ch, &preview_config);
        let preview_target = gl.target_new(pw, ph);
        let program_target = gl.target_new(cw, ch);
        let program_preview_target = gl.target_new(pw, ph);
        let preview_ring = PreviewDmabufRing::new(gl.clone(), pw, ph);
        let program_preview_ring = PreviewDmabufRing::new(gl.clone(), pw, ph);
        let scene_a = gl.target_new(cw, ch);
        let scene_b = gl.target_new(cw, ch);
        let (portal_tx, portal_rx) = mpsc::channel();
        let first_scene = profile
            .scenes
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| "scene-1".to_string());
        let audio = AudioEngine::new();
        let mut engine = Self {
            profile: profile.clone(),
            preview_config,
            preview_target,
            program_target,
            program_preview_target,
            preview_ring,
            program_preview_ring,
            web_preview_max: (1280, 720),
            web_preview_target: None,
            web_preview_dirty: true,
            web_browser_seen: HashMap::new(),
            scene_a,
            scene_b,
            sources: HashMap::new(),
            web_engine: None,
            preview_scene_id: first_scene.clone(),
            program_scene_id: first_scene,
            transition: None,
            pending_scene_change: None,
            last_random_kind: None,
            stinger_texture: 0,
            stinger_tex_w: 0,
            stinger_tex_h: 0,
            stinger_uploaded_generation: 0,
            recording: None,
            stream: None,
            output,
            capture,
            recording_sink_id: None,
            next_sink_id: 1,
            audio,
            portal_tx,
            portal_rx,
            events: Vec::new(),
            last_tick: clock.now(),
            clock,
            preview_dirty: true,
            program_target_fresh: false,
            browser_seen: HashMap::new(),
            browser_interactions: HashMap::new(),
            browser_interactions_open: HashSet::new(),
            portal_selection_pending: HashSet::new(),
            media_paused_sources: HashSet::new(),
            preview_active: false,
            web_preview_active: false,
            browser_clipboard_text: None,
            browser_clear_in_progress: false,
            browser_data_cleared_notice: false,
            output_fps: crate::fps::OutputFps::default(),
            yuv_converters: HashMap::new(),
            filter_scratch: RefCell::new(FilterScratch::default()),
            backdrop_scratch: RefCell::new(FilterScratch::default()),
            drop_shadow_scratch: RefCell::new(FilterScratch::default()),
            background_state: RefCell::new(HashMap::new()),
            vision_sessions: HashMap::new(),
            modnet_download: None,
            background_epoch: 1,
            gl,
        };
        engine.audio.refresh_defaults();
        engine.apply_profile(&profile);
        Ok(engine)
    }

    pub fn emit(&mut self, event: EngineEvent) {
        match &event {
            EngineEvent::Info(msg) => log::info!("{msg}"),
            EngineEvent::Error(msg) => log::error!("{msg}"),
            EngineEvent::StreamReconnecting => log::warn!("stream reconnecting"),
            EngineEvent::StreamReconnected => log::info!("stream reconnected"),
            EngineEvent::RecordingSaved(path) => {
                log::info!("recording saved: {}", path.display());
            }
            EngineEvent::SourceToken { .. } => {}
        }
        self.events.push(event);
    }

    /// Current intrinsic pixel dimensions of a source's texture, when available.
    /// The GUI uses this to show the rendered size of bounded placements.
    pub fn source_dimensions(&self, source_id: &str) -> Option<(f32, f32)> {
        let rt = self.sources.get(source_id)?;
        match &rt.texture {
            SourceTexture::Texture { width, height, .. } if *width > 0 && *height > 0 => {
                Some((*width as f32, *height as f32))
            }
            SourceTexture::Browser => rt.browser.as_ref().and_then(|browser| {
                browser.shared.try_borrow().ok().and_then(|gpu| {
                    if gpu.target.width > 0 && gpu.target.height > 0 {
                        Some((gpu.target.width as f32, gpu.target.height as f32))
                    } else {
                        None
                    }
                })
            }),
            _ => None,
        }
    }

    pub fn ensure_web_engine(&mut self) -> Result<(), String> {
        if self.web_engine.is_none() {
            let data_dir = camerino_model::config::browser_data_dir();
            let cache_dir = camerino_model::config::browser_cache_dir();
            match WebEngine::init(self.gl.gl_access(), &data_dir, &cache_dir) {
                Ok(engine) => {
                    if let Some(text) = self.browser_clipboard_text.as_deref() {
                        engine.set_clipboard_text(text);
                    }
                    self.web_engine = Some(engine);
                }
                Err(e) => {
                    self.emit(EngineEvent::Error(e.clone()));
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn apply_profile(&mut self, profile: &Profile) {
        self.gl.make_current();
        self.profile = profile.clone();
        self.mark_preview_dirty();
        self.program_target_fresh = false;
        let cw = profile.canvas.width.max(2);
        let ch = profile.canvas.height.max(2);
        let (pw, ph) = preview_dims(cw, ch, &self.preview_config);
        self.program_target.resize(cw, ch);
        self.scene_a.resize(cw, ch);
        self.scene_b.resize(cw, ch);
        self.preview_target.resize(pw, ph);
        self.program_preview_target.resize(pw, ph);
        self.preview_ring.resize(pw, ph);
        self.program_preview_ring.resize(pw, ph);
        if self.web_preview_target.is_some() {
            let (ww, wh) = web_preview_dims(cw, ch, self.web_preview_max);
            if let Some(target) = self.web_preview_target.as_mut() {
                target.resize(ww, wh);
            }
            self.web_browser_seen.clear();
        }

        if profile.scenes.is_empty() {
            // Keep at least one scene reference valid; UI prevents deleting the last scene.
        }
        let valid_ids: HashSet<&str> = profile.scenes.iter().map(|s| s.id.as_str()).collect();
        if !valid_ids.contains(self.preview_scene_id.as_str()) {
            if let Some(first) = profile.scenes.first() {
                self.preview_scene_id = first.id.clone();
            }
        }
        if !valid_ids.contains(self.program_scene_id.as_str()) {
            self.program_scene_id = self.preview_scene_id.clone();
        }
        if self.transition.is_some() {
            let invalid = self.transition.as_ref().is_some_and(|t| {
                !valid_ids.contains(t.to_scene.as_str())
                    || !valid_ids.contains(t.from_scene.as_str())
            });
            if invalid {
                self.cancel_transition();
            }
        }
        if !profile.studio_mode
            && self.transition.is_none()
            && self.preview_scene_id != self.program_scene_id
        {
            self.preview_scene_id = self.program_scene_id.clone();
        }
        // Audio channels first so media sources get their rings.
        self.audio.sync_channels(profile);
        self.sync_sources(profile);
        self.sync_background_removal(profile);
        self.update_audio_scene_mix(self.clock.now());
        self.apply_camera_controls(profile);
        self.update_source_activity();
    }

    pub(crate) fn audio_scene_mix(&self, now: Instant) -> SceneAudioMix {
        if let Some((kind, _dir, progress, elapsed_ms, point_ms, _duration)) =
            self.transition_render_info(now)
        {
            let (from, to) = self.transition_scene_ids();
            scene_audio_mix_for_transition(kind, progress, elapsed_ms, point_ms, from, to)
        } else {
            SceneAudioMix {
                from: None,
                to: Some(self.program_scene_id.clone()),
                from_gain: 0.0,
                to_gain: 1.0,
            }
        }
    }

    pub(crate) fn update_audio_scene_mix(&self, now: Instant) {
        self.audio.set_scene_mix(self.audio_scene_mix(now));
    }

    pub(crate) fn apply_camera_controls(&mut self, profile: &Profile) {
        let mut failures = Vec::new();
        for src in &profile.sources {
            let SourceKind::Camera { controls, .. } = &src.kind else {
                continue;
            };
            let Some((device, defaults, previous)) = self.sources.get(&src.id).and_then(|rt| {
                rt.camera_device.as_ref().map(|device| {
                    (
                        device.clone(),
                        rt.camera_defaults.clone(),
                        rt.camera_applied_controls.clone(),
                    )
                })
            }) else {
                continue;
            };
            if &previous == controls {
                continue;
            }
            let mut apply_map = controls.clone();
            for name in previous.keys() {
                if !apply_map.contains_key(name) {
                    if let Some(default) = defaults.get(name) {
                        apply_map.insert(name.clone(), *default);
                    }
                }
            }
            let res = camera_v4l2::apply(&device, &apply_map);
            if let Some(rt) = self.sources.get_mut(&src.id) {
                match res {
                    Ok(()) => {
                        rt.camera_apply_error = None;
                        rt.camera_applied_controls = controls.clone();
                    }
                    Err(e) => {
                        let msg = format!("Camera '{}': {e}", src.name);
                        let is_new = rt.camera_apply_error.as_deref() != Some(msg.as_str());
                        rt.camera_apply_error = Some(msg.clone());
                        if is_new {
                            failures.push(msg);
                        }
                    }
                }
            }
        }
        for msg in failures {
            self.emit(EngineEvent::Error(msg));
        }
    }

    pub(crate) fn camera_device_path(node_id: u32, node_name: &str) -> Option<String> {
        let nodes = camerino_capture::pw::list_video_sources();
        if !node_name.is_empty() {
            if let Some(node) = nodes.iter().find(|n| n.name_string() == node_name) {
                let path = node.path_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
        if node_id != 0 {
            if let Some(node) = nodes.iter().find(|n| n.id == node_id) {
                let path = node.path_string();
                if !path.is_empty() {
                    return Some(path);
                }
            }
        }
        None
    }

    /// Updates the maximum preview box and resizes the preview render targets.
    /// Only affects the UI preview panes, not Canvas or output targets.
    pub fn set_preview_config(&mut self, preview: &PreviewConfig) {
        let preview = preview.clamped();
        if self.preview_config == preview {
            return;
        }
        self.preview_config = preview;
        self.gl.make_current();
        let cw = self.profile.canvas.width.max(2);
        let ch = self.profile.canvas.height.max(2);
        let (pw, ph) = preview_dims(cw, ch, &self.preview_config);
        self.preview_target.resize(pw, ph);
        self.program_preview_target.resize(pw, ph);
        self.preview_ring.resize(pw, ph);
        self.program_preview_ring.resize(pw, ph);
        self.preview_dirty = true;
    }

    /// Sets the maximum box for the dedicated web preview target. The target
    /// itself is allocated only while web viewers are connected.
    pub fn set_web_preview_config(&mut self, max_width: u32, max_height: u32) {
        let max = (max_width.max(16), max_height.max(16));
        if self.web_preview_max == max {
            return;
        }
        self.web_preview_max = max;
        self.web_preview_dirty = true;
        if self.web_preview_target.is_some() {
            self.gl.make_current();
            let cw = self.profile.canvas.width.max(2);
            let ch = self.profile.canvas.height.max(2);
            let (ww, wh) = web_preview_dims(cw, ch, max);
            if let Some(target) = self.web_preview_target.as_mut() {
                target.resize(ww, wh);
            }
        }
    }

    pub(crate) fn kind_fingerprint(kind: &SourceKind, canvas: &CanvasConfig) -> String {
        match kind {
            // Restore token updates must not recreate a live portal capture.
            SourceKind::Monitor { .. } => "monitor".to_string(),
            SourceKind::Window { .. } => "window".to_string(),
            // Decode size is capped to the canvas, so recreate on canvas changes.
            SourceKind::Media { .. } => format!(
                "{}@{}x{}",
                serde_json::to_string(kind).unwrap_or_default(),
                canvas.width.max(2),
                canvas.height.max(2)
            ),
            // Camera controls are applied live; only device and format recreate capture.
            SourceKind::Camera {
                node_id,
                node_name,
                format,
                ..
            } => format!("camera:{node_id}:{node_name}:{format:?}"),
            // Muting a browser source is handled live without recreating its web view.
            // Only the active input mode's content participates in the fingerprint.
            SourceKind::Browser {
                mode,
                url,
                path,
                html,
                css,
                js,
                transparent,
                base_width,
                base_height,
                ..
            } => {
                let (url, path, html) = match mode {
                    BrowserMode::Url => (url.clone(), String::new(), String::new()),
                    BrowserMode::File => (String::new(), path.clone(), String::new()),
                    BrowserMode::Html => (String::new(), String::new(), html.clone()),
                };
                serde_json::to_string(&SourceKind::Browser {
                    mode: *mode,
                    url,
                    path,
                    html,
                    css: css.clone(),
                    js: js.clone(),
                    transparent: *transparent,
                    muted: false,
                    base_width: *base_width,
                    base_height: *base_height,
                })
                .unwrap_or_default()
            }
            _ => serde_json::to_string(kind).unwrap_or_default(),
        }
    }

    pub fn reset_for_profile(&mut self, profile: &Profile) {
        self.cancel_transition();
        self.pending_scene_change = None;
        self.browser_interactions.clear();
        self.browser_interactions_open.clear();
        self.portal_selection_pending.clear();
        self.media_paused_sources.clear();
        self.browser_seen.clear();
        let ids: Vec<String> = self.sources.keys().cloned().collect();
        for id in ids {
            if let Some(rt) = self.sources.remove(&id) {
                self.drop_runtime(rt);
            }
            self.clear_media_audio_ring(&id);
        }
        self.last_random_kind = None;
        let first = profile
            .scenes
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| "scene-1".to_string());
        self.preview_scene_id = first.clone();
        self.program_scene_id = first;
        self.apply_profile(profile);
    }

    pub(crate) fn clear_media_audio_ring(&self, source_id: &str) {
        if let Some(channel) = self.profile.audio_channels.iter().find(|channel| {
            channel.kind == AudioChannelKind::Media
                && channel.source_id.as_deref() == Some(source_id)
        }) {
            if let Some(ring) = self.audio.ring_for_channel(&channel.id) {
                ring.clear();
            }
        }
    }

    pub(crate) fn sync_sources(&mut self, profile: &Profile) {
        self.gl.make_current();
        let shutdown_visible = self.shutdown_visible_sources();
        let all_sources: Vec<&SourceConfig> = profile
            .sources
            .iter()
            .filter(|source| !source.kind.is_audio())
            .collect();
        let wanted: HashSet<String> = all_sources
            .iter()
            .filter(|source| {
                !source.shuts_down_when_not_visible() || shutdown_visible.contains(&source.id)
            })
            .map(|s| s.id.clone())
            .collect();

        let stale: Vec<String> = self
            .sources
            .keys()
            .filter(|id| !wanted.contains(*id))
            .cloned()
            .collect();
        for id in stale {
            if let Some(rt) = self.sources.remove(&id) {
                self.drop_runtime(rt);
            }
            self.clear_media_audio_ring(&id);
            self.browser_interactions.remove(&id);
            self.browser_interactions_open.remove(&id);
            self.browser_seen.remove(&id);
            self.portal_selection_pending.remove(&id);
        }

        for src in all_sources {
            if !wanted.contains(&src.id) {
                continue;
            }
            let fp = Self::kind_fingerprint(&src.kind, &profile.canvas);
            let needs_create = match self.sources.get(&src.id) {
                Some(rt) => rt.fingerprint != fp,
                None => true,
            };
            if needs_create {
                if let Some(old) = self.sources.remove(&src.id) {
                    self.drop_runtime(old);
                }
                self.clear_media_audio_ring(&src.id);
                if matches!(src.kind, SourceKind::Browser { .. }) {
                    self.browser_interactions.remove(&src.id);
                    self.browser_seen.remove(&src.id);
                } else {
                    self.browser_interactions_open.remove(&src.id);
                }
                let rt = self.create_runtime(src, profile, fp);
                self.sources.insert(src.id.clone(), rt);
                match &src.kind {
                    SourceKind::Monitor { restore_token } => {
                        if let Some(token) = restore_token.as_ref().filter(|t| !t.is_empty()) {
                            self.request_portal(
                                src.id.clone(),
                                PortalSource::Monitor,
                                Some(token.clone()),
                            );
                        }
                    }
                    SourceKind::Window { restore_token } => {
                        if let Some(token) = restore_token.as_ref().filter(|t| !t.is_empty()) {
                            self.request_portal(
                                src.id.clone(),
                                PortalSource::Window,
                                Some(token.clone()),
                            );
                        }
                    }
                    _ => {}
                }
            } else {
                // Browser mute can change without recreating the view.
                let desired_muted = match &src.kind {
                    SourceKind::Browser { muted, .. } => {
                        Some(*muted || self.is_preloading_source(&src.id))
                    }
                    _ => None,
                };
                if let (Some(desired_muted), Some(rt)) =
                    (desired_muted, self.sources.get_mut(&src.id))
                {
                    if let Some(browser) = rt.browser.as_mut() {
                        if browser.muted != desired_muted {
                            browser.view.set_muted(desired_muted);
                            browser.muted = desired_muted;
                        }
                    }
                }
            }
        }
        self.media_paused_sources.retain(|id| {
            profile
                .sources
                .iter()
                .any(|source| source.id == *id && matches!(source.kind, SourceKind::Media { .. }))
        });
    }

    pub(crate) fn drop_runtime(&mut self, mut rt: SourceRuntime) {
        if let Some(stop) = rt.portal_stop.take() {
            let _ = stop.send(());
        }
        if let Some(mut capture) = rt.capture.take() {
            capture.stop();
        }
        rt.media = None;
        rt.background.stop(&self.gl);
        if let Some(browser) = rt.browser.take() {
            drop(browser.view);
            drop(browser.shared);
        }
        if let SourceTexture::Texture { texture, .. } = rt.texture {
            self.gl.texture_destroy(texture);
        }
        rt.texture = SourceTexture::None;
    }

    pub(crate) fn create_runtime(
        &mut self,
        src: &SourceConfig,
        profile: &Profile,
        fingerprint: String,
    ) -> SourceRuntime {
        let mut rt = SourceRuntime::empty(fingerprint);
        self.gl.make_current();
        match &src.kind {
            SourceKind::SolidColor { color } => {
                let rgba = color_to_rgb(color);
                let tex = self.gl.texture_create(1, 1, &rgba);
                rt.texture = SourceTexture::Texture {
                    texture: tex,
                    width: 1,
                    height: 1,
                    flags: 0,
                };
            }
            SourceKind::Text {
                text,
                font_family,
                font_size,
                color,
                max_width,
            } => {
                if let Some(rendered) =
                    render_text(text, font_family, *font_size, color, *max_width)
                {
                    let tex = self.gl.texture_create(
                        rendered.width,
                        rendered.height,
                        &rendered.bgra_premultiplied,
                    );
                    rt.texture = SourceTexture::Texture {
                        texture: tex,
                        width: rendered.width,
                        height: rendered.height,
                        flags: FLAG_SWIZZLE | FLAG_PREMULT,
                    };
                } else {
                    rt.texture = SourceTexture::None;
                }
            }
            SourceKind::Image { path } => {
                if let Some(img) = load_image(path) {
                    let tex = self.gl.texture_create(img.width, img.height, &img.rgba);
                    rt.texture = SourceTexture::Texture {
                        texture: tex,
                        width: img.width,
                        height: img.height,
                        flags: 0,
                    };
                } else if !path.is_empty() {
                    self.emit(EngineEvent::Error(format!("Failed to load image: {path}")));
                }
            }
            SourceKind::Media {
                path,
                loop_playback,
            } => {
                let channel_id = profile
                    .audio_channels
                    .iter()
                    .find(|c| {
                        c.kind == AudioChannelKind::Media
                            && c.source_id.as_deref() == Some(src.id.as_str())
                    })
                    .map(|c| c.id.clone());
                let ring = channel_id.and_then(|cid| self.audio.ring_for_channel(&cid));
                if !path.is_empty() {
                    let start_paused = self.media_paused_sources.contains(&src.id)
                        || self.is_preloading_source(&src.id);
                    match MediaRuntime::new(
                        src.id.clone(),
                        path.clone(),
                        *loop_playback,
                        ring,
                        profile.canvas.width.max(2),
                        profile.canvas.height.max(2),
                        start_paused,
                    ) {
                        Ok(media) => rt.media = Some(media),
                        Err(e) => self.emit(EngineEvent::Error(format!(
                            "Media source '{}': {e}",
                            src.name
                        ))),
                    }
                }
            }
            SourceKind::Browser {
                mode,
                url,
                path,
                html,
                css,
                js,
                transparent,
                muted,
                base_width,
                base_height,
            } => {
                if self.ensure_web_engine().is_ok() {
                    let mut initial_url = String::new();
                    let mut inline_html: Option<&str> = None;
                    match mode {
                        BrowserMode::Url => initial_url.push_str(url),
                        BrowserMode::File => {
                            let trimmed = path.trim();
                            if !trimmed.is_empty() {
                                match browser_file_uri(trimmed) {
                                    Ok(uri) => initial_url = uri,
                                    Err(e) => {
                                        self.emit(EngineEvent::Error(format!(
                                            "Browser source '{}': {e}",
                                            src.name
                                        )));
                                        let expanded =
                                            camerino_model::config::expand_tilde(trimmed);
                                        if expanded.is_absolute() && !expanded.is_dir() {
                                            initial_url = file_path_uri(&expanded);
                                        }
                                    }
                                }
                            }
                        }
                        BrowserMode::Html => {
                            if !html.is_empty() {
                                inline_html = Some(html.as_str());
                            }
                        }
                    }
                    self.gl.make_current();
                    let w = (*base_width).max(16);
                    let h = (*base_height).max(16);
                    let target = self.gl.target_new(w, h);
                    self.gl.bind_target(Some(&target));
                    self.gl.clear(0.0, 0.0, 0.0, 0.0);
                    let shared = Rc::new(RefCell::new(BrowserShared {
                        target,
                        gl: self.gl.clone(),
                        temp_texture: 0,
                        temp_w: 0,
                        temp_h: 0,
                        width: w,
                        height: h,
                        seq: 0,
                        load_state: 0,
                        needed: true,
                        events: Vec::new(),
                    }));
                    let shared_ptr = Rc::as_ptr(&shared) as *mut c_void;
                    let callbacks = camerino_web::WebCallbacks {
                        frame: Some(browser_frame_callback),
                        cursor: Some(crate::browser::browser_cursor_callback),
                        script_dialog: Some(crate::browser::browser_script_dialog_callback),
                        auth: Some(crate::browser::browser_auth_callback),
                        file_chooser: Some(crate::browser::browser_file_chooser_callback),
                        load_state: Some(browser_load_state_callback),
                        user: shared_ptr,
                    };
                    let desired_muted = *muted || self.is_preloading_source(&src.id);
                    match unsafe {
                        WebView::new(
                            &initial_url,
                            w,
                            h,
                            *transparent,
                            css,
                            js,
                            desired_muted,
                            callbacks,
                        )
                    } {
                        Some(view) => {
                            if let Some(content) = inline_html {
                                view.load_html(content);
                            }
                            rt.browser = Some(BrowserRuntime {
                                view,
                                shared,
                                muted: desired_muted,
                                visible: true,
                                shared_needed: true,
                            });
                            rt.texture = SourceTexture::Browser;
                        }
                        None => {
                            self.emit(EngineEvent::Error(format!(
                                "Failed to create browser source '{}'",
                                src.name
                            )));
                        }
                    }
                }
            }
            SourceKind::Camera {
                node_id,
                node_name,
                format,
                ..
            } => {
                rt.capture_status = if *node_id == 0 && node_name.is_empty() {
                    "No camera selected".to_string()
                } else {
                    format!("Starting camera {node_name}...")
                };
                if *node_id != 0 || !node_name.is_empty() {
                    let (target_id, target_object) = if !node_name.is_empty() {
                        (None, node_name.clone())
                    } else {
                        (Some(*node_id), String::new())
                    };
                    let device_path = Self::camera_device_path(*node_id, node_name);
                    rt.camera_device = device_path.clone();
                    let capabilities = device_path
                        .as_deref()
                        .and_then(|device| camera_v4l2::query(device).ok());
                    if let Some(caps) = &capabilities {
                        rt.camera_defaults = caps
                            .controls
                            .iter()
                            .map(|c| (c.name.clone(), c.default_value))
                            .collect();
                    }
                    let mut fixed_format = format.map(|f| (f.width, f.height, f.fps));
                    if let (Some(caps), Some(f)) = (capabilities.as_ref(), format) {
                        if !caps.supports_format(f.width, f.height, f.fps) {
                            fixed_format = None;
                            self.emit(EngineEvent::Info(format!(
                                "Camera '{}' does not support {}×{} @ {} fps; using Auto format",
                                src.name, f.width, f.height, f.fps
                            )));
                        }
                    }
                    let prefer_cpu = profile.uses_background_removal(&src.id);
                    match self.create_capture(
                        target_id,
                        &target_object,
                        None,
                        fixed_format,
                        prefer_cpu,
                    ) {
                        Ok(capture) => {
                            rt.capture = Some(capture);
                            rt.capture_status = "Capturing".to_string();
                        }
                        Err(e) => {
                            self.emit(EngineEvent::Error(format!(
                                "Capture failed for '{}': {e}",
                                src.name
                            )));
                            rt.capture_status = format!("Capture error: {e}");
                        }
                    }
                }
            }
            SourceKind::Monitor { restore_token } => {
                rt.token = restore_token.clone();
                rt.capture_status = "No monitor selected".to_string();
            }
            SourceKind::Window { restore_token } => {
                rt.token = restore_token.clone();
                rt.capture_status = "No window selected".to_string();
            }
            SourceKind::AudioInput { .. } | SourceKind::AudioOutput { .. } => {}
        }
        rt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_file_uri_encodes_path_and_rejects_missing_or_relative() {
        let dir = std::env::temp_dir().join(format!("camerino-web-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("my page.html");
        std::fs::write(&file, "<h1>hi</h1>").unwrap();
        let uri = browser_file_uri(file.to_str().unwrap()).unwrap();
        assert!(uri.starts_with("file:///"));
        assert!(uri.ends_with("/my%20page.html"));

        assert!(browser_file_uri("relative.html")
            .unwrap_err()
            .contains("absolute"));
        let missing = dir.join("missing.html");
        assert!(browser_file_uri(missing.to_str().unwrap())
            .unwrap_err()
            .contains("not found"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
