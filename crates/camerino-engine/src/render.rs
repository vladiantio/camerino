use super::*;

impl Engine {
    pub(crate) fn mark_preview_dirty(&mut self) {
        self.preview_dirty = true;
        self.web_preview_dirty = true;
    }

    fn add_scene_video_sources(&self, scene_id: &str, ids: &mut HashSet<String>) {
        let Some(scene) = self.profile.scene(scene_id) else {
            return;
        };
        for placement in &scene.placements {
            if !placement.visible || placement.opacity <= 0.0 {
                continue;
            }
            if self
                .profile
                .source(&placement.source_id)
                .is_some_and(|source| source.kind.is_audio())
            {
                continue;
            }
            ids.insert(placement.source_id.clone());
        }
    }

    /// Sources whose visual frames can be composited right now: visible
    /// placements in the active Program/Preview Scene(s), both sides of an
    /// active Transition, and any Browser Source with an open interaction window.
    pub(crate) fn active_video_sources(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        if self.transition.is_some() {
            let (from, to) = self.transition_scene_ids();
            self.add_scene_video_sources(&from, &mut ids);
            self.add_scene_video_sources(&to, &mut ids);
        } else {
            self.add_scene_video_sources(&self.program_scene_id, &mut ids);
            if self.profile.studio_mode {
                self.add_scene_video_sources(&self.preview_scene_id, &mut ids);
            }
        }
        for id in &self.browser_interactions_open {
            ids.insert(id.clone());
        }
        ids
    }

    /// Sources that are actually being displayed or sent to a visual consumer.
    /// Used only for Sources configured with `shutdown_when_not_visible`.
    pub(crate) fn shutdown_visible_sources(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        let program_consumed =
            self.has_active_outputs() || self.web_preview_active || self.preview_active;
        if self.transition.is_some() {
            if program_consumed {
                let (from, to) = self.transition_scene_ids();
                self.add_scene_video_sources(&from, &mut ids);
                self.add_scene_video_sources(&to, &mut ids);
            }
        } else if program_consumed {
            self.add_scene_video_sources(&self.program_scene_id, &mut ids);
            if self.preview_active && self.profile.studio_mode {
                self.add_scene_video_sources(&self.preview_scene_id, &mut ids);
            }
        }
        for id in &self.browser_interactions_open {
            ids.insert(id.clone());
        }
        for id in &self.portal_selection_pending {
            ids.insert(id.clone());
        }
        if let Some(pending) = self.pending_scene_change.as_ref() {
            for id in &pending.wait_sources {
                ids.insert(id.clone());
            }
        }
        ids
    }

    pub(crate) fn is_preloading_source(&self, source_id: &str) -> bool {
        self.pending_scene_change
            .as_ref()
            .is_some_and(|pending| pending.wait_sources.iter().any(|id| id == source_id))
    }

    fn shutdown_runtimes_out_of_sync(&self) -> bool {
        let has_shutdown_sources = self
            .profile
            .sources
            .iter()
            .any(SourceConfig::shuts_down_when_not_visible);
        if !has_shutdown_sources {
            return false;
        }
        let visible = self.shutdown_visible_sources();
        self.profile
            .sources
            .iter()
            .filter(|source| !source.kind.is_audio())
            .any(|source| {
                source.shuts_down_when_not_visible()
                    && (visible.contains(&source.id) != self.sources.contains_key(&source.id))
            })
    }

    pub(crate) fn update_source_activity(&mut self) -> HashSet<String> {
        if self.shutdown_runtimes_out_of_sync() {
            let profile = self.profile.clone();
            self.sync_sources(&profile);
            self.sync_background_removal(&profile);
            self.apply_camera_controls(&profile);
            self.mark_preview_dirty();
            self.program_target_fresh = false;
        }
        let needed = self.active_video_sources();
        let preloading: HashSet<String> = self
            .pending_scene_change
            .as_ref()
            .map(|pending| pending.wait_sources.iter().cloned().collect())
            .unwrap_or_default();
        for (id, rt) in self.sources.iter_mut() {
            let active = needed.contains(id);
            let producing = active || preloading.contains(id);
            // Media decoders stay running while hidden: Media audio is global,
            // and restarting ffmpeg on scene activation adds startup latency and
            // an initial burst of frames. Hidden Media frames are simply not
            // uploaded or composed.
            if let Some(capture) = rt.capture.as_ref() {
                capture.wanted.store(producing, Ordering::Relaxed);
            }
            let Some(browser) = rt.browser.as_mut() else {
                continue;
            };
            if browser.visible != producing {
                browser.view.set_visible(producing);
                browser.visible = producing;
            }
            let configured_muted = self.profile.source(id).is_some_and(|source| {
                matches!(source.kind, SourceKind::Browser { muted: true, .. })
            });
            let desired_muted = configured_muted || preloading.contains(id);
            if browser.muted != desired_muted {
                browser.view.set_muted(desired_muted);
                browser.muted = desired_muted;
            }
            if browser.shared_needed != browser.visible {
                let synced = {
                    let shared = browser.shared.clone();
                    let mut ok = false;
                    if let Ok(mut gpu) = shared.try_borrow_mut() {
                        gpu.needed = browser.visible;
                        ok = true;
                    };
                    ok
                };
                if synced {
                    browser.shared_needed = browser.visible;
                }
            }
        }
        needed
    }

    pub(crate) fn transition_render_info(
        &self,
        now: Instant,
    ) -> Option<(u8, SlideDir, f32, f64, u64, u64)> {
        let t = self.transition.as_ref()?;
        let elapsed_ms = now.saturating_duration_since(t.started).as_millis() as f64;
        let (kind, duration_ms, dir, point_ms) = match &t.kind {
            ActiveTransitionKind::Fade { duration_ms } => {
                (0u8, *duration_ms as u64, SlideDir::Left, 0u64)
            }
            ActiveTransitionKind::Slide { dir, duration_ms } => {
                (1u8, *duration_ms as u64, *dir, 0u64)
            }
            ActiveTransitionKind::Stinger {
                point_ms,
                duration_ms,
                ..
            } => (2u8, *duration_ms, SlideDir::Left, *point_ms),
        };
        let duration = duration_ms.max(1) as f64;
        let progress = (elapsed_ms / duration).clamp(0.0, 1.0) as f32;
        Some((kind, dir, progress, elapsed_ms, point_ms, duration_ms))
    }

    pub(crate) fn transition_scene_ids(&self) -> (String, String) {
        match &self.transition {
            Some(tr) => (tr.from_scene.clone(), tr.to_scene.clone()),
            None => (String::new(), String::new()),
        }
    }

    pub(crate) fn render_transition_scene_pair(
        &self,
        profile: &Profile,
        from_id: &str,
        to_id: &str,
    ) {
        if let Some(scene) = profile.scene(from_id) {
            self.render_scene(scene, &self.scene_a, 1.0);
        } else {
            self.gl.bind_target(Some(&self.scene_a));
            self.gl.clear(0.0, 0.0, 0.0, 1.0);
        }
        if let Some(scene) = profile.scene(to_id) {
            self.render_scene(scene, &self.scene_b, 1.0);
        } else {
            self.gl.bind_target(Some(&self.scene_b));
            self.gl.clear(0.0, 0.0, 0.0, 1.0);
        }
    }

    /// Renders the preview canvas (and optionally the Program preview pane) on demand.
    /// Returns true when the preview images changed and should be uploaded to the UI.
    pub fn render_previews(&mut self, include_program: bool) -> bool {
        let needed = self.update_source_activity();
        let mut browser_changed = false;
        let mut browser_updates: Vec<(String, u64)> = Vec::new();
        for (id, rt) in &self.sources {
            if !needed.contains(id) {
                continue;
            }
            if let Some(b) = rt.browser.as_ref() {
                if let Ok(gpu) = b.shared.try_borrow() {
                    let seen = self.browser_seen.get(id).copied();
                    if seen != Some(gpu.seq) {
                        browser_changed = true;
                    }
                    browser_updates.push((id.clone(), gpu.seq));
                }
            }
        }
        let transition_active = self.transition.is_some();
        let pending = self.has_pending_frames();
        if !self.preview_dirty && !pending && !browser_changed && !transition_active {
            return false;
        }
        self.gl.make_current();
        if self.upload_pending_frames() {
            self.web_preview_dirty = true;
        }
        self.update_stinger_texture();
        let profile = self.profile.clone();
        let cw = profile.canvas.width.max(2);
        let ch = profile.canvas.height.max(2);
        let preview_w = self.preview_target.width;
        let preview_scale = preview_w as f32 / cw as f32;
        let now = self.clock.now();
        let transition_info = self.transition_render_info(now);
        if transition_info.is_some() {
            self.update_audio_scene_mix(now);
        }

        if !profile.studio_mode {
            if let Some((kind, dir, t, elapsed_ms, point_ms, _duration)) = transition_info {
                let (from_id, to_id) = self.transition_scene_ids();
                self.render_transition_scene_pair(&profile, &from_id, &to_id);
                self.composite_transition_preview(
                    &self.preview_target,
                    kind,
                    dir,
                    t,
                    elapsed_ms,
                    point_ms,
                    cw,
                    ch,
                    preview_scale,
                );
            } else if self.has_active_outputs() && self.program_target_fresh {
                // Program already rendered this exact scene for an active
                // Output; copy it at preview resolution instead of compositing
                // the scene a second time.
                self.gl.bind_target(Some(&self.preview_target));
                self.gl.draw_target_ex(
                    &self.preview_target,
                    &self.program_target,
                    0.0,
                    0.0,
                    self.preview_target.width as f32,
                    self.preview_target.height as f32,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_COPY | FLAG_FLIP | FLAG_OPAQUE,
                    1.0,
                );
            } else {
                let preview_scene_id = self.program_scene_id.clone();
                if let Some(scene) = profile.scene(&preview_scene_id).cloned() {
                    self.render_scene(&scene, &self.preview_target, preview_scale);
                } else {
                    self.gl.bind_target(Some(&self.preview_target));
                    self.gl.clear(0.0, 0.0, 0.0, 1.0);
                }
            }
        } else {
            let preview_scene_id = self.preview_scene_id.clone();
            if let Some(scene) = profile.scene(&preview_scene_id).cloned() {
                self.render_scene(&scene, &self.preview_target, preview_scale);
            } else {
                self.gl.bind_target(Some(&self.preview_target));
                self.gl.clear(0.0, 0.0, 0.0, 1.0);
            }
        }

        if !include_program {
            self.preview_dirty = false;
            for (id, seq) in browser_updates {
                self.browser_seen.insert(id, seq);
            }
            return true;
        }
        if let Some((kind, dir, t, elapsed_ms, point_ms, _duration)) = transition_info {
            let (from_id, to_id) = self.transition_scene_ids();
            self.render_transition_scene_pair(&profile, &from_id, &to_id);
            self.composite_transition_preview(
                &self.program_preview_target,
                kind,
                dir,
                t,
                elapsed_ms,
                point_ms,
                cw,
                ch,
                preview_scale,
            );
        } else {
            let program_scene_id = self.program_scene_id.clone();
            if let Some(scene) = profile.scene(&program_scene_id).cloned() {
                self.render_scene(&scene, &self.program_preview_target, preview_scale);
            } else {
                self.gl.bind_target(Some(&self.program_preview_target));
                self.gl.clear(0.0, 0.0, 0.0, 1.0);
            }
        }
        self.preview_dirty = false;
        for (id, seq) in browser_updates {
            self.browser_seen.insert(id, seq);
        }
        true
    }

    pub(crate) fn upload_pending_frames(&mut self) -> bool {
        let needed = self.update_source_activity();
        let mut uploaded_any = self.upload_background_frames_and_masks();
        // Upload media / capture frames only for Sources that are actually composited.
        let source_ids: Vec<String> = self
            .sources
            .keys()
            .filter(|id| needed.contains(*id))
            .cloned()
            .collect();
        for id in &source_ids {
            let gl = self.gl.clone();
            let Some(rt) = self.sources.get_mut(id) else {
                continue;
            };
            let media_frame = rt.media.as_ref().and_then(|m| {
                let uploaded = m.uploaded_generation;
                m.latest_frame().filter(|f| f.generation != uploaded)
            });
            if let Some(frame) = media_frame {
                let tex_flags = if frame.bgra {
                    FLAG_SWIZZLE | FLAG_OPAQUE
                } else {
                    0
                };
                match &mut rt.texture {
                    SourceTexture::Texture {
                        texture,
                        width,
                        height,
                        flags,
                    } => {
                        if *texture != 0 && *width == frame.width && *height == frame.height {
                            gl.texture_update(*texture, frame.width, frame.height, &frame.data);
                            *flags = tex_flags;
                        } else {
                            if *texture != 0 {
                                gl.texture_destroy(*texture);
                            }
                            *texture = gl.texture_create(frame.width, frame.height, &frame.data);
                            *width = frame.width;
                            *height = frame.height;
                            *flags = tex_flags;
                        }
                    }
                    other => {
                        if let SourceTexture::Texture { texture, .. } = other {
                            if *texture != 0 {
                                gl.texture_destroy(*texture);
                            }
                        }
                        let tex = gl.texture_create(frame.width, frame.height, &frame.data);
                        *other = SourceTexture::Texture {
                            texture: tex,
                            width: frame.width,
                            height: frame.height,
                            flags: tex_flags,
                        };
                    }
                }
                uploaded_any = true;
                if let Some(media) = rt.media.as_mut() {
                    media.uploaded_generation = frame.generation;
                }
            }

            let cap_info = rt.capture.as_ref().and_then(|cap| {
                let uploaded = cap.uploaded_generation;
                let l = cap.latest.lock().unwrap();
                let has_frame = !l.data.is_empty() || l.dma.is_some();
                if l.generation != uploaded && l.width > 0 && l.height > 0 && has_frame {
                    Some((l.width, l.height, l.format_code, l.generation))
                } else {
                    None
                }
            });
            if let Some((w, h, fmt, gen)) = cap_info {
                let flags = FLAG_OPAQUE | if fmt == 0 { FLAG_SWIZZLE } else { 0 };
                let mut import_error: Option<String> = None;
                if let Some(cap) = rt.capture.as_ref() {
                    let l = cap.latest.lock().unwrap();
                    match &mut rt.texture {
                        SourceTexture::Texture {
                            texture,
                            width,
                            height,
                            flags: f,
                        } if *texture != 0 && *width == w && *height == h => {
                            if let Some(dma) = l.dma.as_ref() {
                                if !gl.texture_update_dmabuf(
                                    *texture,
                                    w,
                                    h,
                                    dma.fourcc,
                                    dma.modifier,
                                    dma.fd,
                                    dma.offset,
                                    dma.stride,
                                ) {
                                    import_error = Some(camerino_render::gl::last_gl_error());
                                }
                            } else {
                                gl.texture_update(*texture, w, h, &l.data);
                            }
                            *f = flags;
                        }
                        other => {
                            if let SourceTexture::Texture { texture, .. } = other {
                                if *texture != 0 {
                                    gl.texture_destroy(*texture);
                                }
                            }
                            let tex = if let Some(dma) = l.dma.as_ref() {
                                let tex = gl.texture_create(w, h, &[]);
                                if !gl.texture_update_dmabuf(
                                    tex,
                                    w,
                                    h,
                                    dma.fourcc,
                                    dma.modifier,
                                    dma.fd,
                                    dma.offset,
                                    dma.stride,
                                ) {
                                    import_error = Some(camerino_render::gl::last_gl_error());
                                }
                                tex
                            } else {
                                gl.texture_create(w, h, &l.data)
                            };
                            *other = SourceTexture::Texture {
                                texture: tex,
                                width: w,
                                height: h,
                                flags,
                            };
                        }
                    }
                }
                uploaded_any = true;
                if let Some(cap_mut) = rt.capture.as_mut() {
                    cap_mut.uploaded_generation = gen;
                    if let Some(err) = import_error {
                        if !cap_mut.import_error_logged {
                            cap_mut.import_error_logged = true;
                            log::warn!("dmabuf texture import failed: {err}");
                        }
                    }
                }
            }
        }
        uploaded_any
    }

    pub(crate) fn has_pending_frames(&self) -> bool {
        let needed = self.active_video_sources();
        for (id, rt) in &self.sources {
            if !needed.contains(id) {
                continue;
            }
            if let Some(media) = rt.media.as_ref() {
                if media.latest_generation() != media.uploaded_generation {
                    return true;
                }
            }
            if let Some(cap) = rt.capture.as_ref() {
                let uploaded = cap.uploaded_generation;
                let l = cap.latest.lock().unwrap();
                if l.generation != uploaded
                    && l.width > 0
                    && l.height > 0
                    && (!l.data.is_empty() || l.dma.is_some())
                {
                    return true;
                }
            }
        }
        self.background_pending()
    }

    pub(crate) fn update_stinger_texture(&mut self) {
        // Update stinger texture.
        let gl_stinger = self.gl.clone();
        if let Some(t) = self.transition.as_mut() {
            if let ActiveTransitionKind::Stinger { runtime, .. } = &mut t.kind {
                if let Some(frame) = runtime.latest_frame() {
                    if frame.generation != runtime.uploaded_generation {
                        if self.stinger_texture == 0
                            || self.stinger_tex_w != frame.width
                            || self.stinger_tex_h != frame.height
                        {
                            if self.stinger_texture != 0 {
                                gl_stinger.texture_destroy(self.stinger_texture);
                            }
                            self.stinger_texture =
                                gl_stinger.texture_create(frame.width, frame.height, &frame.data);
                            self.stinger_tex_w = frame.width;
                            self.stinger_tex_h = frame.height;
                        } else {
                            gl_stinger.texture_update(
                                self.stinger_texture,
                                frame.width,
                                frame.height,
                                &frame.data,
                            );
                        }
                        self.stinger_uploaded_generation = frame.generation;
                        runtime.uploaded_generation = frame.generation;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn composite_transition(
        &self,
        kind: u8,
        dir: SlideDir,
        t: f32,
        elapsed_ms: f64,
        point_ms: u64,
        cw: u32,
        ch: u32,
        scale: f32,
    ) {
        self.gl.bind_target(Some(&self.program_target));
        self.gl.clear(0.0, 0.0, 0.0, 1.0);
        let w = cw as f32;
        let h = ch as f32;
        let stinger_tex = self.stinger_texture;
        let stinger_w = self.stinger_tex_w as f32;
        let stinger_h = self.stinger_tex_h as f32;
        let target = &self.program_target;
        let a = &self.scene_a;
        let b = &self.scene_b;
        let gl = &self.gl;
        match kind {
            0 => {
                gl.draw_target_ex(
                    target,
                    a,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                gl.draw_target_ex(
                    target,
                    b,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    t,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
            }
            1 => {
                let (ax, ay, bx, by) = match dir {
                    SlideDir::Left => (-w * t, 0.0, w * (1.0 - t), 0.0),
                    SlideDir::Right => (w * t, 0.0, -w * (1.0 - t), 0.0),
                    SlideDir::Up => (0.0, -h * t, 0.0, h * (1.0 - t)),
                    SlideDir::Down => (0.0, h * t, 0.0, -h * (1.0 - t)),
                };
                gl.draw_target_ex(
                    target,
                    a,
                    ax,
                    ay,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                gl.draw_target_ex(
                    target,
                    b,
                    bx,
                    by,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
            }
            _ => {
                let show_b = elapsed_ms >= point_ms as f64;
                let scene = if show_b { b } else { a };
                gl.draw_target_ex(
                    target,
                    scene,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                if stinger_tex != 0 {
                    gl.draw_texture(
                        target,
                        stinger_tex,
                        stinger_w,
                        stinger_h,
                        0.0,
                        0.0,
                        w,
                        h,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        1.0,
                        0,
                        scale,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn composite_transition_preview(
        &self,
        target: &GlTarget,
        kind: u8,
        dir: SlideDir,
        t: f32,
        elapsed_ms: f64,
        point_ms: u64,
        cw: u32,
        ch: u32,
        scale: f32,
    ) {
        self.gl.bind_target(Some(target));
        self.gl.clear(0.0, 0.0, 0.0, 1.0);
        let w = cw as f32;
        let h = ch as f32;
        let stinger_tex = self.stinger_texture;
        let stinger_w = self.stinger_tex_w as f32;
        let stinger_h = self.stinger_tex_h as f32;
        let a = &self.scene_a;
        let b = &self.scene_b;
        let gl = &self.gl;
        match kind {
            0 => {
                gl.draw_target_ex(
                    target,
                    a,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                gl.draw_target_ex(
                    target,
                    b,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    t,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
            }
            1 => {
                let (ax, ay, bx, by) = match dir {
                    SlideDir::Left => (-w * t, 0.0, w * (1.0 - t), 0.0),
                    SlideDir::Right => (w * t, 0.0, -w * (1.0 - t), 0.0),
                    SlideDir::Up => (0.0, -h * t, 0.0, h * (1.0 - t)),
                    SlideDir::Down => (0.0, h * t, 0.0, -h * (1.0 - t)),
                };
                gl.draw_target_ex(
                    target,
                    a,
                    ax,
                    ay,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                gl.draw_target_ex(
                    target,
                    b,
                    bx,
                    by,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
            }
            _ => {
                let show_b = elapsed_ms >= point_ms as f64;
                let scene = if show_b { b } else { a };
                gl.draw_target_ex(
                    target,
                    scene,
                    0.0,
                    0.0,
                    w,
                    h,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    1.0,
                    FLAG_FLIP | FLAG_OPAQUE,
                    scale,
                );
                if stinger_tex != 0 {
                    gl.draw_texture(
                        target,
                        stinger_tex,
                        stinger_w,
                        stinger_h,
                        0.0,
                        0.0,
                        w,
                        h,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        1.0,
                        0,
                        scale,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn with_filtered_source<R>(
        &self,
        source_id: &str,
        filters: &[VideoFilterConfig],
        background: Option<BackgroundFilterInput>,
        texture: u32,
        flags: c_int,
        width: u32,
        height: u32,
        draw: impl FnOnce(&GlTarget) -> R,
    ) -> Option<R> {
        let has_filters = filters.iter().any(|filter| filter.is_enabled());
        if !has_filters && background.is_none() {
            return None;
        }
        let mut scratch = self.filter_scratch.borrow_mut();
        let (a, b) = scratch.ensure(&self.gl, width, height)?;
        self.gl.filter_normalize(a, texture, flags);
        let mut current_is_a = true;
        if let Some(background) = background {
            let (src, dst) = if current_is_a { (a, b) } else { (b, a) };
            if self.apply_background_mask(source_id, background, src, dst) {
                current_is_a = !current_is_a;
            }
        }
        for filter in filters {
            if !filter.is_enabled() {
                continue;
            }
            let (src, dst) = if current_is_a { (a, b) } else { (b, a) };
            match filter {
                VideoFilterConfig::ColorCorrection {
                    brightness,
                    contrast,
                    saturation,
                    hue,
                    gamma,
                    ..
                } => {
                    self.gl.filter_color_correction(
                        dst,
                        src,
                        *brightness,
                        *contrast,
                        *saturation,
                        *hue,
                        *gamma,
                    );
                    current_is_a = !current_is_a;
                }
                VideoFilterConfig::ChromaKey {
                    color,
                    similarity,
                    smoothness,
                    spill,
                    ..
                } => {
                    let [r, g, b, _] = color_to_rgb(color);
                    self.gl.filter_chroma_key(
                        dst,
                        src,
                        r as f32 / 255.0,
                        g as f32 / 255.0,
                        b as f32 / 255.0,
                        *similarity,
                        *smoothness,
                        *spill,
                    );
                    current_is_a = !current_is_a;
                }
                VideoFilterConfig::Blur { radius, .. } => {
                    if !radius.is_finite() || *radius <= 0.0 {
                        continue;
                    }
                    self.gl.filter_blur(dst, src, *radius, false);
                    current_is_a = !current_is_a;
                    let (src2, dst2) = if current_is_a { (a, b) } else { (b, a) };
                    self.gl.filter_blur(dst2, src2, *radius, true);
                    current_is_a = !current_is_a;
                }
            }
        }
        let result = if current_is_a { a } else { b };
        Some(draw(result))
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_placement_content(
        &self,
        placement: &SourcePlacement,
        kind: Option<&SourceKind>,
        rt: &SourceRuntime,
        target: &GlTarget,
        offset_x: f32,
        offset_y: f32,
        opacity: f32,
        scale: f32,
    ) {
        let solid = matches!(kind, Some(SourceKind::SolidColor { .. }));
        let background = self.background_filter_input(&placement.source_id);
        let rotation = bounds::normalize_rotation(placement.rotation);
        let (frame_pivot_x, frame_pivot_y) = bounds::placement_pivot(placement);
        let pivot_x = frame_pivot_x - offset_x;
        let pivot_y = frame_pivot_y - offset_y;
        let mut mirror_flags = 0;
        if placement.flip_horizontal {
            mirror_flags |= FLAG_MIRROR_H;
        }
        if placement.flip_vertical {
            mirror_flags |= FLAG_MIRROR_V;
        }
        match &rt.texture {
            SourceTexture::None => {}
            SourceTexture::Texture {
                texture,
                width,
                height,
                flags,
            } => {
                if *texture != 0 {
                    let runtime_dims = Some((*width as f32, *height as f32));
                    let intrinsic =
                        kind.and_then(|k| bounds::intrinsic_size(k, placement, runtime_dims));
                    if let Some(geometry) = bounds::placement_geometry(placement, intrinsic) {
                        let visible = geometry.visible;
                        let radius =
                            bounds::clamped_corner_radius(placement.corner_radius, visible);
                        // Solid Color is a uniform 1x1 texture; bounds geometry uses the
                        // stored Auto size as its reference aspect, while the draw samples
                        // the full 1x1 texture into the computed rectangle.
                        let zero_crops = solid && placement.bounds_mode.is_active();
                        let (crop_l, crop_t, crop_r, crop_b) = if zero_crops {
                            (0.0, 0.0, 0.0, 0.0)
                        } else {
                            (
                                geometry.crop_left,
                                geometry.crop_top,
                                geometry.crop_right,
                                geometry.crop_bottom,
                            )
                        };
                        let x = visible.x - offset_x;
                        let y = visible.y - offset_y;
                        if self
                            .with_filtered_source(
                                &placement.source_id,
                                &placement.filters,
                                background,
                                *texture,
                                *flags,
                                *width,
                                *height,
                                |filtered| {
                                    self.gl.bind_target(Some(target));
                                    self.gl.draw_target_ex_filtered_rotated(
                                        target,
                                        filtered,
                                        x,
                                        y,
                                        visible.w,
                                        visible.h,
                                        radius,
                                        crop_l,
                                        crop_t,
                                        crop_r,
                                        crop_b,
                                        opacity,
                                        FLAG_FLIP | FLAG_PREMULT | mirror_flags,
                                        scale,
                                        placement.scale_filter,
                                        rotation,
                                        pivot_x,
                                        pivot_y,
                                    );
                                },
                            )
                            .is_none()
                        {
                            self.gl.bind_target(Some(target));
                            if zero_crops {
                                self.gl.draw_texture_filtered_rotated(
                                    target,
                                    *texture,
                                    1.0,
                                    1.0,
                                    x,
                                    y,
                                    visible.w,
                                    visible.h,
                                    radius,
                                    0.0,
                                    0.0,
                                    0.0,
                                    0.0,
                                    opacity,
                                    *flags | mirror_flags,
                                    scale,
                                    placement.scale_filter,
                                    rotation,
                                    pivot_x,
                                    pivot_y,
                                );
                            } else {
                                self.gl.draw_texture_filtered_rotated(
                                    target,
                                    *texture,
                                    *width as f32,
                                    *height as f32,
                                    x,
                                    y,
                                    visible.w,
                                    visible.h,
                                    radius,
                                    crop_l,
                                    crop_t,
                                    crop_r,
                                    crop_b,
                                    opacity,
                                    *flags | mirror_flags,
                                    scale,
                                    placement.scale_filter,
                                    rotation,
                                    pivot_x,
                                    pivot_y,
                                );
                            }
                        }
                    }
                }
            }
            SourceTexture::Browser => {
                if let Some(browser) = rt.browser.as_ref() {
                    if let Ok(gpu) = browser.shared.try_borrow() {
                        let runtime_dims =
                            Some((gpu.target.width as f32, gpu.target.height as f32));
                        let intrinsic =
                            kind.and_then(|k| bounds::intrinsic_size(k, placement, runtime_dims));
                        if let Some(geometry) = bounds::placement_geometry(placement, intrinsic) {
                            let visible = geometry.visible;
                            let radius =
                                bounds::clamped_corner_radius(placement.corner_radius, visible);
                            let x = visible.x - offset_x;
                            let y = visible.y - offset_y;
                            if self
                                .with_filtered_source(
                                    &placement.source_id,
                                    &placement.filters,
                                    background,
                                    gpu.target.texture_id(),
                                    FLAG_FLIP | FLAG_PREMULT,
                                    gpu.target.width,
                                    gpu.target.height,
                                    |filtered| {
                                        self.gl.bind_target(Some(target));
                                        self.gl.draw_target_ex_filtered_rotated(
                                            target,
                                            filtered,
                                            x,
                                            y,
                                            visible.w,
                                            visible.h,
                                            radius,
                                            geometry.crop_left,
                                            geometry.crop_top,
                                            geometry.crop_right,
                                            geometry.crop_bottom,
                                            opacity,
                                            FLAG_FLIP | FLAG_PREMULT | mirror_flags,
                                            scale,
                                            placement.scale_filter,
                                            rotation,
                                            pivot_x,
                                            pivot_y,
                                        );
                                    },
                                )
                                .is_none()
                            {
                                self.gl.bind_target(Some(target));
                                self.gl.draw_target_ex_filtered_rotated(
                                    target,
                                    &gpu.target,
                                    x,
                                    y,
                                    visible.w,
                                    visible.h,
                                    radius,
                                    geometry.crop_left,
                                    geometry.crop_top,
                                    geometry.crop_right,
                                    geometry.crop_bottom,
                                    opacity,
                                    FLAG_FLIP | FLAG_PREMULT | mirror_flags,
                                    scale,
                                    placement.scale_filter,
                                    rotation,
                                    pivot_x,
                                    pivot_y,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn draw_placement_drop_shadow(
        &self,
        placement: &SourcePlacement,
        target: &GlTarget,
        scale: f32,
    ) {
        if !placement.drop_shadow_enabled
            || !(scale.is_finite() && scale > 0.0)
            || target.width == 0
            || target.height == 0
        {
            return;
        }
        let opacity = placement.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return;
        }
        let [red, green, blue, color_alpha] = color_to_rgb(&placement.drop_shadow_color);
        let color_alpha = color_alpha as f32 / 255.0;
        if color_alpha <= 0.0 {
            return;
        }
        let kind = self
            .profile
            .source(&placement.source_id)
            .map(|source| &source.kind);
        let Some(rt) = self.sources.get(&placement.source_id) else {
            return;
        };
        let Some(content) = placement_visible_content_rect(rt, placement, kind) else {
            return;
        };
        if !(content.x.is_finite()
            && content.y.is_finite()
            && content.w.is_finite()
            && content.h.is_finite()
            && content.w > 0.0
            && content.h > 0.0)
        {
            return;
        }
        let offset_x = if placement.drop_shadow_offset_x.is_finite() {
            placement.drop_shadow_offset_x
        } else {
            0.0
        };
        let offset_y = if placement.drop_shadow_offset_y.is_finite() {
            placement.drop_shadow_offset_y
        } else {
            0.0
        };
        let rotation = bounds::normalize_rotation(placement.rotation);
        let (pivot_x, pivot_y) = bounds::placement_pivot(placement);
        let (offset_x, offset_y) = bounds::rotate_vector(offset_x, offset_y, rotation);
        let aabb = bounds::rotated_rect_aabb(content, pivot_x, pivot_y, rotation);
        let blur = if placement.drop_shadow_blur.is_finite() {
            placement.drop_shadow_blur.clamp(0.0, 1000.0)
        } else {
            0.0
        };
        let blur_px = blur * scale;
        let sigma = blur_px * 0.5;
        let reach_px = if sigma < 0.25 {
            1.0
        } else {
            16.0 * (sigma * 3.0 / 16.0).max(1.0) + 2.0
        };
        let fx0 = aabb.x * scale;
        let fy0 = aabb.y * scale;
        let fx1 = (aabb.x + aabb.w) * scale;
        let fy1 = (aabb.y + aabb.h) * scale;
        let ox = offset_x * scale;
        let oy = offset_y * scale;
        if !(fx0.is_finite()
            && fy0.is_finite()
            && fx1.is_finite()
            && fy1.is_finite()
            && ox.is_finite()
            && oy.is_finite())
        {
            return;
        }
        let target_w = target.width as f32;
        let target_h = target.height as f32;
        let dx0 = (fx0 - reach_px + ox).floor().clamp(0.0, target_w);
        let dy0 = (fy0 - reach_px + oy).floor().clamp(0.0, target_h);
        let dx1 = (fx1 + reach_px + ox).ceil().clamp(0.0, target_w);
        let dy1 = (fy1 + reach_px + oy).ceil().clamp(0.0, target_h);
        if !(dx0.is_finite() && dy0.is_finite() && dx1.is_finite() && dy1.is_finite())
            || dx1 <= dx0
            || dy1 <= dy0
        {
            return;
        }
        let mx0 = ((dx0 - ox) - reach_px).floor();
        let my0 = ((dy0 - oy) - reach_px).floor();
        let mx1 = ((dx1 - ox) + reach_px).ceil();
        let my1 = ((dy1 - oy) + reach_px).ceil();
        let rw_f = mx1 - mx0;
        let rh_f = my1 - my0;
        if !(mx0.is_finite()
            && my0.is_finite()
            && rw_f.is_finite()
            && rh_f.is_finite()
            && rw_f >= 1.0
            && rh_f >= 1.0)
        {
            return;
        }
        let rw = rw_f.ceil() as u32;
        let rh = rh_f.ceil() as u32;
        let mut scratch = self.drop_shadow_scratch.borrow_mut();
        let Some((a, b)) = scratch.ensure(&self.gl, rw, rh) else {
            return;
        };
        {
            self.gl.bind_target(Some(a));
            self.gl.clear(0.0, 0.0, 0.0, 0.0);
        }
        let origin_x = mx0 / scale;
        let origin_y = my0 / scale;
        // Draw the placed content with the identical geometry, filters and
        // corner clipping as the real placement, then keep only its alpha mask.
        self.draw_placement_content(placement, kind, rt, a, origin_x, origin_y, 1.0, scale);
        self.gl.filter_tint_alpha(
            b,
            a,
            red as f32 / 255.0,
            green as f32 / 255.0,
            blue as f32 / 255.0,
            color_alpha,
        );
        if sigma >= 0.25 {
            self.gl.filter_blur(a, b, blur_px, false);
            self.gl.filter_blur(b, a, blur_px, true);
        }
        let dest_x = mx0 / scale + offset_x;
        let dest_y = my0 / scale + offset_y;
        let dest_w = rw as f32 / scale;
        let dest_h = rh as f32 / scale;
        self.gl.bind_target(Some(target));
        self.gl.draw_target_ex(
            target,
            b,
            dest_x,
            dest_y,
            dest_w,
            dest_h,
            0.0,
            0.0,
            0.0,
            0.0,
            opacity,
            FLAG_FLIP | FLAG_PREMULT,
            scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_backdrop_filters(
        &self,
        target: &GlTarget,
        frame: bounds::Rect,
        radius: f32,
        filters: &[BackdropFilterConfig],
        opacity: f32,
        scale: f32,
        rotation: f32,
        pivot_x: f32,
        pivot_y: f32,
    ) {
        if !(scale.is_finite() && scale > 0.0) {
            return;
        }
        let active: Vec<&BackdropFilterConfig> = filters
            .iter()
            .filter(|filter| filter.is_enabled())
            .collect();
        if active.is_empty() || target.width == 0 || target.height == 0 {
            return;
        }
        let mut pad_canvas = 0.0_f32;
        for filter in &active {
            if let BackdropFilterConfig::Blur { radius, .. } = filter {
                if radius.is_finite() && *radius > 0.0 {
                    let sigma = *radius * scale * 0.5;
                    if sigma >= 0.25 {
                        let step = (sigma * 3.0 / 16.0).max(1.0);
                        pad_canvas += 16.0 * step / scale;
                    }
                }
            }
        }
        let pad_px = pad_canvas * scale + 2.0;
        let aabb = bounds::rotated_rect_aabb(frame, pivot_x, pivot_y, rotation);
        let fx0 = aabb.x * scale;
        let fy0 = aabb.y * scale;
        let fx1 = (aabb.x + aabb.w) * scale;
        let fy1 = (aabb.y + aabb.h) * scale;
        if !(fx0.is_finite() && fy0.is_finite() && fx1.is_finite() && fy1.is_finite()) {
            return;
        }
        let width = target.width as f32;
        let height = target.height as f32;
        let rx0 = (fx0 - pad_px).floor().clamp(0.0, width) as u32;
        let ry0 = (fy0 - pad_px).floor().clamp(0.0, height) as u32;
        let rx1 = (fx1 + pad_px).ceil().clamp(0.0, width) as u32;
        let ry1 = (fy1 + pad_px).ceil().clamp(0.0, height) as u32;
        if rx1 <= rx0 || ry1 <= ry0 {
            return;
        }
        let rw = rx1 - rx0;
        let rh = ry1 - ry0;
        {
            let mut scratch = self.backdrop_scratch.borrow_mut();
            let Some((a, b)) = scratch.ensure(&self.gl, rw, rh) else {
                return;
            };
            self.gl.filter_copy_region(
                a,
                target.texture_id(),
                width,
                height,
                rx0 as f32,
                (target.height - ry1) as f32,
            );
            let mut current_is_a = true;
            for filter in &active {
                let (src, dst) = if current_is_a { (a, b) } else { (b, a) };
                match filter {
                    BackdropFilterConfig::ColorCorrection {
                        brightness,
                        contrast,
                        saturation,
                        hue,
                        gamma,
                        ..
                    } => {
                        self.gl.filter_color_correction(
                            dst,
                            src,
                            *brightness,
                            *contrast,
                            *saturation,
                            *hue,
                            *gamma,
                        );
                        current_is_a = !current_is_a;
                    }
                    BackdropFilterConfig::Blur { radius, .. } => {
                        let radius_px = *radius * scale;
                        if !radius_px.is_finite() || radius_px < 0.5 {
                            continue;
                        }
                        self.gl.filter_blur(dst, src, radius_px, false);
                        current_is_a = !current_is_a;
                        let (src2, dst2) = if current_is_a { (a, b) } else { (b, a) };
                        self.gl.filter_blur(dst2, src2, radius_px, true);
                        current_is_a = !current_is_a;
                    }
                }
            }
            let result = if current_is_a { a } else { b };
            let crop_l = fx0 - rx0 as f32;
            let crop_t = fy0 - ry0 as f32;
            let crop_r = rx1 as f32 - fx1;
            let crop_b = ry1 as f32 - fy1;
            self.gl.bind_target(Some(target));
            if rotation == 0.0 {
                self.gl.draw_target_ex_filtered(
                    target,
                    result,
                    frame.x,
                    frame.y,
                    frame.w,
                    frame.h,
                    radius,
                    crop_l,
                    crop_t,
                    crop_r,
                    crop_b,
                    opacity,
                    FLAG_FLIP | FLAG_PREMULT,
                    scale,
                    ScaleFilter::Bilinear,
                );
            } else {
                self.gl.draw_target_masked(
                    target,
                    result,
                    rx0 as f32 / scale,
                    ry0 as f32 / scale,
                    rw as f32 / scale,
                    rh as f32 / scale,
                    opacity,
                    FLAG_FLIP | FLAG_PREMULT,
                    scale,
                    frame.x,
                    frame.y,
                    frame.w,
                    frame.h,
                    radius,
                    pivot_x,
                    pivot_y,
                    rotation,
                );
            }
        }
    }

    pub(crate) fn render_scene(&self, scene: &SceneConfig, target: &GlTarget, scale: f32) {
        self.gl.bind_target(Some(target));
        self.gl.clear(0.0, 0.0, 0.0, 1.0);
        for placement in &scene.placements {
            if !placement.visible || placement.opacity <= 0.0 {
                continue;
            }
            if self
                .profile
                .source(&placement.source_id)
                .is_some_and(|source| source.kind.is_audio())
            {
                continue;
            }
            let opacity = placement.opacity.clamp(0.0, 1.0);
            let rotation = bounds::normalize_rotation(placement.rotation);
            let (pivot_x, pivot_y) = bounds::placement_pivot(placement);
            let kind = self
                .profile
                .source(&placement.source_id)
                .map(|source| &source.kind);
            let solid = matches!(kind, Some(SourceKind::SolidColor { .. }));
            let content_visible = self
                .sources
                .get(&placement.source_id)
                .and_then(|rt| placement_visible_content_rect(rt, placement, kind));
            let silhouette = bounds::shadow_silhouette(placement, content_visible, kind);
            let shadow_radius =
                silhouette.map(|rect| bounds::clamped_corner_radius(placement.corner_radius, rect));
            self.draw_placement_drop_shadow(placement, target, scale);
            if let (Some(silhouette), Some(radius)) = (silhouette, shadow_radius) {
                for shadow in &placement.shadows {
                    if shadow.kind == ShadowKind::Outer {
                        draw_placement_shadow(
                            &self.gl, target, silhouette, radius, shadow, opacity, scale, rotation,
                            pivot_x, pivot_y,
                        );
                    }
                }
            }
            let frame = bounds::decoration_frame(placement);
            if !placement.backdrop_filters.is_empty() {
                if let Some(frame) = frame {
                    let radius = bounds::clamped_corner_radius(placement.corner_radius, frame);
                    self.apply_backdrop_filters(
                        target,
                        frame,
                        radius,
                        &placement.backdrop_filters,
                        opacity,
                        scale,
                        rotation,
                        pivot_x,
                        pivot_y,
                    );
                }
            }
            if placement.fill_enabled && !solid {
                if let Some(frame) = frame {
                    let [r, g, b, a] = color_to_rgb(&placement.fill_color);
                    let radius = bounds::clamped_corner_radius(placement.corner_radius, frame);
                    self.gl.draw_rect_rotated(
                        target,
                        frame.x,
                        frame.y,
                        frame.w,
                        frame.h,
                        radius,
                        r as f32 / 255.0,
                        g as f32 / 255.0,
                        b as f32 / 255.0,
                        (a as f32 / 255.0) * opacity,
                        scale,
                        rotation,
                        pivot_x,
                        pivot_y,
                    );
                }
            }
            if let Some(rt) = self.sources.get(&placement.source_id) {
                self.draw_placement_content(placement, kind, rt, target, 0.0, 0.0, opacity, scale);
            }
            if let (Some(silhouette), Some(radius)) = (silhouette, shadow_radius) {
                for shadow in &placement.shadows {
                    if shadow.kind == ShadowKind::Inner {
                        draw_placement_shadow(
                            &self.gl, target, silhouette, radius, shadow, opacity, scale, rotation,
                            pivot_x, pivot_y,
                        );
                    }
                }
            }
            if placement.stroke_enabled {
                if let (Some(frame), Some((inner, outer))) = (
                    frame,
                    bounds::stroke_distances(placement.stroke_width, placement.stroke_align),
                ) {
                    let [r, g, b, a] = color_to_rgb(&placement.stroke_color);
                    let radius = bounds::clamped_corner_radius(placement.corner_radius, frame);
                    self.gl.draw_rect_stroke_rotated(
                        target,
                        frame.x,
                        frame.y,
                        frame.w,
                        frame.h,
                        radius,
                        inner,
                        outer,
                        r as f32 / 255.0,
                        g as f32 / 255.0,
                        b as f32 / 255.0,
                        (a as f32 / 255.0) * opacity,
                        scale,
                        rotation,
                        pivot_x,
                        pivot_y,
                    );
                }
            }
        }
    }
}
