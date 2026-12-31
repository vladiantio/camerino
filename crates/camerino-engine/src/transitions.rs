use super::*;

impl Engine {
    fn source_load_status(&self, source_id: &str) -> SourceLoadStatus {
        let Some(source) = self.profile.source(source_id) else {
            return SourceLoadStatus::Failed("source no longer exists".to_string());
        };
        match &source.kind {
            SourceKind::Media { path, .. } => {
                if path.trim().is_empty() {
                    return SourceLoadStatus::Failed("has no video selected".to_string());
                }
                let Some(rt) = self.sources.get(source_id) else {
                    return SourceLoadStatus::Pending;
                };
                match rt.media.as_ref() {
                    Some(media) if media.latest_generation() > 0 => SourceLoadStatus::Ready,
                    Some(_) => SourceLoadStatus::Pending,
                    None => SourceLoadStatus::Failed("failed to load media".to_string()),
                }
            }
            SourceKind::Browser { .. } => {
                let Some(rt) = self.sources.get(source_id) else {
                    return SourceLoadStatus::Pending;
                };
                let Some(browser) = rt.browser.as_ref() else {
                    return SourceLoadStatus::Failed("browser unavailable".to_string());
                };
                let Ok(shared) = browser.shared.try_borrow() else {
                    return SourceLoadStatus::Pending;
                };
                if shared.load_state == 2 {
                    SourceLoadStatus::Failed("page failed to load".to_string())
                } else if shared.load_state == 1 && shared.seq > 0 {
                    SourceLoadStatus::Ready
                } else {
                    SourceLoadStatus::Pending
                }
            }
            SourceKind::Camera {
                node_id, node_name, ..
            } => {
                if *node_id == 0 && node_name.trim().is_empty() {
                    return SourceLoadStatus::Failed("has no camera selected".to_string());
                }
                let Some(rt) = self.sources.get(source_id) else {
                    return SourceLoadStatus::Pending;
                };
                if rt.capture_status.starts_with("Capture error:") {
                    return SourceLoadStatus::Failed(rt.capture_status.clone());
                }
                let Some(capture) = rt.capture.as_ref() else {
                    return if rt.capture_status.starts_with("Starting") {
                        SourceLoadStatus::Pending
                    } else {
                        SourceLoadStatus::Failed("camera failed to start".to_string())
                    };
                };
                let latest = capture.latest.lock().unwrap();
                if latest.generation > 0
                    && latest.width > 0
                    && latest.height > 0
                    && (!latest.data.is_empty() || latest.dma.is_some())
                {
                    SourceLoadStatus::Ready
                } else {
                    SourceLoadStatus::Pending
                }
            }
            SourceKind::Monitor { restore_token } | SourceKind::Window { restore_token } => {
                let has_token = restore_token
                    .as_deref()
                    .is_some_and(|token| !token.trim().is_empty());
                let runtime_ready = self.sources.get(source_id).is_some_and(|rt| {
                    rt.portal_stop.is_some()
                        || rt
                            .token
                            .as_deref()
                            .is_some_and(|token| !token.trim().is_empty())
                });
                if !has_token && !runtime_ready && !self.sources.contains_key(source_id) {
                    return SourceLoadStatus::Failed(
                        if matches!(source.kind, SourceKind::Monitor { .. }) {
                            "has no monitor selected"
                        } else {
                            "has no window selected"
                        }
                        .to_string(),
                    );
                }
                let Some(rt) = self.sources.get(source_id) else {
                    return SourceLoadStatus::Pending;
                };
                if rt.capture_status.starts_with("Selection failed:")
                    || rt.capture_status.starts_with("Capture error:")
                {
                    return SourceLoadStatus::Failed(rt.capture_status.clone());
                }
                let Some(capture) = rt.capture.as_ref() else {
                    if rt.capture_status == "Selecting source…" || rt.portal_stop.is_some() {
                        return SourceLoadStatus::Pending;
                    }
                    return SourceLoadStatus::Failed(
                        if matches!(source.kind, SourceKind::Monitor { .. }) {
                            "has no monitor selected"
                        } else {
                            "has no window selected"
                        }
                        .to_string(),
                    );
                };
                let latest = capture.latest.lock().unwrap();
                if latest.generation > 0
                    && latest.width > 0
                    && latest.height > 0
                    && (!latest.data.is_empty() || latest.dma.is_some())
                {
                    SourceLoadStatus::Ready
                } else {
                    SourceLoadStatus::Pending
                }
            }
            _ => SourceLoadStatus::Ready,
        }
    }

    fn validate_wait_source(&self, source: &SourceConfig) -> Result<(), String> {
        match &source.kind {
            SourceKind::Media { path, .. } if path.trim().is_empty() => Err(format!(
                "Scene change pending failed: Media source '{}' has no video selected",
                source.name
            )),
            SourceKind::Camera {
                node_id, node_name, ..
            } if *node_id == 0 && node_name.trim().is_empty() => Err(format!(
                "Scene change pending failed: Camera source '{}' has no camera selected",
                source.name
            )),
            SourceKind::Monitor { restore_token }
                if restore_token
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                    && !self.portal_selection_pending.contains(&source.id)
                    && !self.sources.get(&source.id).is_some_and(|rt| {
                        rt.portal_stop.is_some()
                            || rt
                                .token
                                .as_deref()
                                .is_some_and(|token| !token.trim().is_empty())
                    }) =>
            {
                Err(format!(
                    "Scene change pending failed: Monitor source '{}' has no monitor selected",
                    source.name
                ))
            }
            SourceKind::Window { restore_token }
                if restore_token
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                    && !self.portal_selection_pending.contains(&source.id)
                    && !self.sources.get(&source.id).is_some_and(|rt| {
                        rt.portal_stop.is_some()
                            || rt
                                .token
                                .as_deref()
                                .is_some_and(|token| !token.trim().is_empty())
                    }) =>
            {
                Err(format!(
                    "Scene change pending failed: Window source '{}' has no window selected",
                    source.name
                ))
            }
            _ => Ok(()),
        }
    }

    fn wait_sources_for_scene(&self, scene_id: &str) -> Result<Vec<String>, String> {
        let Some(scene) = self.profile.scene(scene_id) else {
            return Err("Scene not found".to_string());
        };
        let mut wait_sources = Vec::new();
        for placement in &scene.placements {
            if !placement.visible || placement.opacity <= 0.0 {
                continue;
            }
            let Some(source) = self.profile.source(&placement.source_id) else {
                continue;
            };
            if source.kind.is_audio() || !source.waits_until_loaded() {
                continue;
            }
            match self.source_load_status(&source.id) {
                SourceLoadStatus::Ready => {
                    if !self.is_preloading_source(&source.id) {
                        continue;
                    }
                }
                SourceLoadStatus::Failed(reason) => {
                    return Err(format!(
                        "Scene change pending failed: source '{}' {reason}",
                        source.name
                    ));
                }
                SourceLoadStatus::Pending => {}
            }
            self.validate_wait_source(source)?;
            if !wait_sources.iter().any(|id| id == &source.id) {
                wait_sources.push(source.id.clone());
            }
        }
        Ok(wait_sources)
    }

    fn cancel_pending_scene_change(&mut self) -> bool {
        if self.pending_scene_change.take().is_some() {
            self.update_source_activity();
            self.mark_preview_dirty();
            true
        } else {
            false
        }
    }

    fn set_pending_scene_change(
        &mut self,
        target_scene: String,
        action: PendingSceneAction,
        wait_sources: Vec<String>,
    ) {
        self.pending_scene_change = Some(PendingSceneChange {
            target_scene,
            action,
            wait_sources,
        });
        self.update_source_activity();
    }

    pub(crate) fn advance_pending_scene_change(&mut self) {
        let Some(pending) = self.pending_scene_change.as_ref() else {
            return;
        };
        let target = pending.target_scene.clone();
        let scene_name = self
            .profile
            .scene(&target)
            .map(|scene| scene.name.clone())
            .unwrap_or_else(|| target.clone());
        if self.profile.scene(&target).is_none() {
            self.pending_scene_change = None;
            self.update_source_activity();
            self.mark_preview_dirty();
            self.emit(EngineEvent::Error(format!(
                "Scene change to '{scene_name}' cancelled: scene no longer exists"
            )));
            return;
        }
        let action = pending.action;
        let wait_sources = pending.wait_sources.clone();
        for source_id in &wait_sources {
            if let SourceLoadStatus::Failed(reason) = self.source_load_status(source_id) {
                let source_name = self
                    .profile
                    .source(source_id)
                    .map(|source| source.name.clone())
                    .unwrap_or_else(|| source_id.clone());
                self.pending_scene_change = None;
                self.update_source_activity();
                self.mark_preview_dirty();
                self.emit(EngineEvent::Error(format!(
                    "Scene change to '{scene_name}' cancelled: source '{source_name}' {reason}"
                )));
                return;
            }
        }
        if wait_sources
            .iter()
            .any(|source_id| self.source_load_status(source_id) != SourceLoadStatus::Ready)
        {
            return;
        }

        // Keep the pending preload set alive while the action runs so its
        // intermediate update_source_activity calls do not shut down the
        // preloaded Sources before the target Scene becomes active.
        let result = match action {
            PendingSceneAction::SelectPreview => {
                self.mark_preview_dirty();
                self.preview_scene_id = target.clone();
                self.update_source_activity();
                Ok(())
            }
            PendingSceneAction::SceneChange { cut } => self.apply_scene_change_ready(&target, cut),
            PendingSceneAction::TakeTransition => self.take_transition_ready(),
            PendingSceneAction::CutToPreview => {
                self.cut_to(&target);
                Ok(())
            }
        };
        self.pending_scene_change = None;
        if let Err(error) = result {
            self.emit(EngineEvent::Error(error));
        }
        self.update_source_activity();
        for source_id in wait_sources {
            if self.media_paused_sources.contains(&source_id) {
                continue;
            }
            let is_media = self
                .profile
                .source(&source_id)
                .is_some_and(|source| matches!(source.kind, SourceKind::Media { .. }));
            if !is_media {
                continue;
            }
            if let Some(media) = self
                .sources
                .get_mut(&source_id)
                .and_then(|rt| rt.media.as_mut())
            {
                if !media.is_playing() {
                    media.resume();
                }
            }
        }
        self.update_source_activity();
        self.mark_preview_dirty();
        self.program_target_fresh = false;
    }

    pub(crate) fn transition_spec_from_selected(&mut self) -> TransitionSpec {
        let sel = self.profile.transitions.selected.trim().to_string();
        let spec = self.spec_for_name(&sel);
        if sel == "random" {
            self.random_spec()
        } else {
            spec
        }
    }

    pub(crate) fn spec_for_name(&self, name: &str) -> TransitionSpec {
        let t = &self.profile.transitions;
        match name {
            "cut" => TransitionSpec::Cut,
            "fade" => TransitionSpec::Fade {
                duration_ms: t.fade_duration_ms,
            },
            "slide_left" => TransitionSpec::Slide {
                dir: SlideDir::Left,
                duration_ms: t.slide_duration_ms,
            },
            "slide_right" => TransitionSpec::Slide {
                dir: SlideDir::Right,
                duration_ms: t.slide_duration_ms,
            },
            "slide_up" => TransitionSpec::Slide {
                dir: SlideDir::Up,
                duration_ms: t.slide_duration_ms,
            },
            "slide_down" => TransitionSpec::Slide {
                dir: SlideDir::Down,
                duration_ms: t.slide_duration_ms,
            },
            "stinger" => TransitionSpec::Stinger {
                path: t.stinger_path.clone(),
                point_ms: t.stinger_transition_point_ms as u64,
                audio: t.stinger_audio,
            },
            _ => TransitionSpec::Fade {
                duration_ms: t.fade_duration_ms,
            },
        }
    }

    pub(crate) fn random_spec(&mut self) -> TransitionSpec {
        let mut names = vec![
            "fade",
            "slide_left",
            "slide_right",
            "slide_up",
            "slide_down",
        ];
        let t = &self.profile.transitions;
        if !t.stinger_path.trim().is_empty() {
            names.push("stinger");
        }
        let candidates: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| Some(*n) != self.last_random_kind.as_deref())
            .collect();
        let pool = if candidates.is_empty() {
            names.clone()
        } else {
            candidates
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0);
        let idx = nanos % pool.len();
        let chosen = pool[idx];
        self.last_random_kind = Some(chosen.to_string());
        self.spec_for_name(chosen)
    }

    pub fn select_scene_preview(&mut self, scene_id: &str) -> Result<(), String> {
        if self.profile.scene(scene_id).is_none() {
            return Err("Scene not found".to_string());
        }
        if self
            .pending_scene_change
            .as_ref()
            .is_some_and(|pending| pending.target_scene == scene_id)
        {
            return Ok(());
        }
        let current_visible = if self.profile.studio_mode {
            self.preview_scene_id.clone()
        } else {
            self.program_scene_id.clone()
        };
        if self.pending_scene_change.is_some() && scene_id == current_visible {
            self.cancel_pending_scene_change();
            return Ok(());
        }
        if self.profile.studio_mode {
            let wait_sources = self.wait_sources_for_scene(scene_id)?;
            self.cancel_pending_scene_change();
            if wait_sources.is_empty() {
                self.mark_preview_dirty();
                self.preview_scene_id = scene_id.to_string();
                self.update_source_activity();
            } else {
                self.set_pending_scene_change(
                    scene_id.to_string(),
                    PendingSceneAction::SelectPreview,
                    wait_sources,
                );
            }
            return Ok(());
        }
        if self.pending_scene_change.is_some()
            && self
                .transition
                .as_ref()
                .is_some_and(|t| t.to_scene == scene_id)
        {
            self.cancel_pending_scene_change();
            return Ok(());
        }
        if self
            .transition
            .as_ref()
            .is_some_and(|t| t.to_scene == scene_id)
        {
            return Ok(());
        }
        if self.transition.is_none()
            && self.pending_scene_change.is_none()
            && scene_id == self.program_scene_id
        {
            return Ok(());
        }
        let wait_sources = self.wait_sources_for_scene(scene_id)?;
        self.cancel_pending_scene_change();
        self.mark_preview_dirty();
        if wait_sources.is_empty() {
            self.preview_scene_id = scene_id.to_string();
            self.take_transition_ready()
        } else {
            self.set_pending_scene_change(
                scene_id.to_string(),
                PendingSceneAction::SceneChange { cut: false },
                wait_sources,
            );
            Ok(())
        }
    }

    pub(crate) fn resolve_scene_name(&self, target: &str) -> Option<String> {
        self.profile
            .scenes
            .iter()
            .find(|s| s.name == target || s.id == target)
            .map(|s| s.id.clone())
    }

    pub(crate) fn offset_scene(&self, base: &str, delta: isize) -> Option<String> {
        let n = self.profile.scenes.len();
        if n == 0 {
            return None;
        }
        let idx = self
            .profile
            .scenes
            .iter()
            .position(|s| s.id == base)
            .unwrap_or(0) as isize;
        let next = ((idx + delta) % n as isize + n as isize) % n as isize;
        Some(self.profile.scenes[next as usize].id.clone())
    }

    /// Scene switch via CLI/GUI action; resolves name/next/prev and performs cut/transition.
    pub fn scene_change(&mut self, target: &str, cut: bool) -> Result<String, String> {
        let base = if let Some(pending) = self.pending_scene_change.as_ref() {
            pending.target_scene.clone()
        } else if self.profile.studio_mode || self.transition.is_some() {
            self.preview_scene_id.clone()
        } else {
            self.program_scene_id.clone()
        };
        let resolved = match target {
            "next" => self.offset_scene(&base, 1),
            "prev" => self.offset_scene(&base, -1),
            other => self.resolve_scene_name(other),
        }
        .ok_or_else(|| format!("Scene not found: {target}"))?;
        let name = self
            .profile
            .scene(&resolved)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| resolved.clone());
        if self
            .pending_scene_change
            .as_ref()
            .is_some_and(|pending| pending.target_scene == resolved)
        {
            return Ok(name);
        }
        let current_visible = if self.profile.studio_mode {
            self.preview_scene_id.clone()
        } else {
            self.program_scene_id.clone()
        };
        if self.pending_scene_change.is_some() && resolved == current_visible {
            self.cancel_pending_scene_change();
            return Ok(name);
        }
        if self.pending_scene_change.is_some()
            && self
                .transition
                .as_ref()
                .is_some_and(|t| t.to_scene == resolved)
        {
            self.cancel_pending_scene_change();
        }
        if self.profile.studio_mode {
            let wait_sources = self.wait_sources_for_scene(&resolved)?;
            self.cancel_pending_scene_change();
            if wait_sources.is_empty() {
                self.preview_scene_id = resolved.clone();
                if cut {
                    self.cut_to(&resolved);
                } else {
                    self.take_transition_ready()?;
                }
            } else {
                self.set_pending_scene_change(
                    resolved.clone(),
                    PendingSceneAction::SceneChange { cut },
                    wait_sources,
                );
            }
        } else {
            if self
                .transition
                .as_ref()
                .is_some_and(|t| t.to_scene == resolved)
            {
                if cut {
                    self.cut_to(&resolved);
                }
                return Ok(name);
            }
            if !cut
                && self.transition.is_none()
                && self.pending_scene_change.is_none()
                && resolved == self.program_scene_id
            {
                return Ok(name);
            }
            let wait_sources = self.wait_sources_for_scene(&resolved)?;
            self.cancel_pending_scene_change();
            if wait_sources.is_empty() {
                self.preview_scene_id = resolved.clone();
                if cut {
                    self.cut_to(&resolved);
                } else {
                    self.take_transition_ready()?;
                }
            } else {
                self.set_pending_scene_change(
                    resolved.clone(),
                    PendingSceneAction::SceneChange { cut },
                    wait_sources,
                );
            }
        }
        Ok(name)
    }

    pub(crate) fn cut_to(&mut self, scene_id: &str) {
        self.mark_preview_dirty();
        self.program_target_fresh = false;
        self.cancel_transition();
        self.program_scene_id = scene_id.to_string();
        self.preview_scene_id = scene_id.to_string();
        self.update_audio_scene_mix(self.clock.now());
        self.update_source_activity();
    }

    fn apply_scene_change_ready(&mut self, target: &str, cut: bool) -> Result<(), String> {
        if self.transition.is_some() {
            self.finish_transition();
        }
        self.mark_preview_dirty();
        self.preview_scene_id = target.to_string();
        if cut {
            self.cut_to(target);
            Ok(())
        } else {
            self.take_transition_ready()
        }
    }

    pub fn cut_to_preview(&mut self) -> Result<(), String> {
        if self.pending_scene_change.is_some() {
            return Err("Scene change pending".to_string());
        }
        let target = self.preview_scene_id.clone();
        let wait_sources = self.wait_sources_for_scene(&target)?;
        if !wait_sources.is_empty() {
            self.set_pending_scene_change(target, PendingSceneAction::CutToPreview, wait_sources);
            return Ok(());
        }
        self.cut_to(&target);
        Ok(())
    }

    pub fn transition_active(&self) -> bool {
        self.transition.is_some()
    }

    pub fn cancel_transition(&mut self) {
        self.mark_preview_dirty();
        self.program_target_fresh = false;
        if let Some(t) = self.transition.take() {
            if let ActiveTransitionKind::Stinger { mut runtime, .. } = t.kind {
                runtime.stop();
            }
        }
        self.audio.set_stinger_ring(None);
        if self.stinger_texture != 0 {
            self.gl.texture_destroy(self.stinger_texture);
            self.stinger_texture = 0;
            self.stinger_tex_w = 0;
            self.stinger_tex_h = 0;
            self.stinger_uploaded_generation = 0;
        }
        self.update_audio_scene_mix(self.clock.now());
        self.update_source_activity();
    }

    pub fn take_transition(&mut self) -> Result<(), String> {
        if self.pending_scene_change.is_some() {
            return Err("Scene change pending".to_string());
        }
        if self.preview_scene_id == self.program_scene_id && self.transition.is_none() {
            return Ok(());
        }
        let target = self.preview_scene_id.clone();
        let wait_sources = self.wait_sources_for_scene(&target)?;
        if !wait_sources.is_empty() {
            self.set_pending_scene_change(target, PendingSceneAction::TakeTransition, wait_sources);
            return Ok(());
        }
        self.take_transition_ready()
    }

    fn take_transition_ready(&mut self) -> Result<(), String> {
        if self.preview_scene_id == self.program_scene_id && self.transition.is_none() {
            return Ok(());
        }
        // Finish any in-flight transition first so the new one starts from a settled scene.
        if self.transition.is_some() {
            self.finish_transition();
        }
        if !self.profile.studio_mode && self.preview_scene_id == self.program_scene_id {
            return Ok(());
        }
        let spec = self.transition_spec_from_selected();
        let result = self.apply_transition_spec(spec);
        if result.is_err() && !self.profile.studio_mode {
            self.preview_scene_id = self.program_scene_id.clone();
            self.mark_preview_dirty();
        }
        result
    }

    pub(crate) fn apply_transition_spec(&mut self, spec: TransitionSpec) -> Result<(), String> {
        self.mark_preview_dirty();
        let from = self.program_scene_id.clone();
        let to = self.preview_scene_id.clone();
        match spec {
            TransitionSpec::Cut => {
                self.cut_to(&to);
            }
            TransitionSpec::Fade { duration_ms } => {
                if duration_ms == 0 {
                    self.cut_to(&to);
                } else {
                    self.cancel_transition();
                    self.transition = Some(ActiveTransition {
                        from_scene: from,
                        to_scene: to,
                        kind: ActiveTransitionKind::Fade { duration_ms },
                        started: self.clock.now(),
                    });
                }
            }
            TransitionSpec::Slide { dir, duration_ms } => {
                if duration_ms == 0 {
                    self.cut_to(&to);
                } else {
                    self.cancel_transition();
                    self.transition = Some(ActiveTransition {
                        from_scene: from,
                        to_scene: to,
                        kind: ActiveTransitionKind::Slide { dir, duration_ms },
                        started: self.clock.now(),
                    });
                }
            }
            TransitionSpec::Stinger {
                path,
                point_ms,
                audio,
            } => {
                let cw = self.profile.canvas.width.max(2);
                let ch = self.profile.canvas.height.max(2);
                self.cancel_transition();
                let ring = Arc::new(AudioRing::new(SAMPLE_RATE as usize * 2));
                match StingerRuntime::new(
                    path,
                    cw,
                    ch,
                    point_ms,
                    audio,
                    if audio { Some(ring.clone()) } else { None },
                ) {
                    Ok(runtime) => {
                        if audio {
                            self.audio.set_stinger_ring(Some(ring));
                        }
                        let duration_ms = runtime.duration_ms;
                        let point_ms = runtime.transition_point_ms;
                        self.transition = Some(ActiveTransition {
                            from_scene: from,
                            to_scene: to,
                            kind: ActiveTransitionKind::Stinger {
                                runtime,
                                point_ms,
                                duration_ms,
                            },
                            started: self.clock.now(),
                        });
                    }
                    Err(e) => {
                        self.emit(EngineEvent::Error(format!(
                            "Stinger transition failed: {e}"
                        )));
                        return Err(e);
                    }
                }
            }
        }
        self.update_source_activity();
        Ok(())
    }

    pub(crate) fn finish_transition(&mut self) {
        self.mark_preview_dirty();
        self.program_target_fresh = false;
        if let Some(t) = self.transition.take() {
            self.program_scene_id = t.to_scene;
            if let ActiveTransitionKind::Stinger { mut runtime, .. } = t.kind {
                runtime.stop();
            }
        }
        self.audio.set_stinger_ring(None);
        if self.stinger_texture != 0 {
            self.gl.texture_destroy(self.stinger_texture);
            self.stinger_texture = 0;
            self.stinger_tex_w = 0;
            self.stinger_tex_h = 0;
            self.stinger_uploaded_generation = 0;
        }
        self.update_audio_scene_mix(self.clock.now());
        self.update_source_activity();
    }
}
