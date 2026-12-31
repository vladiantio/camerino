use super::*;

impl Engine {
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
        if self.profile.studio_mode {
            self.mark_preview_dirty();
            self.preview_scene_id = scene_id.to_string();
            self.update_source_activity();
            return Ok(());
        }
        if self
            .transition
            .as_ref()
            .is_some_and(|t| t.to_scene == scene_id)
        {
            return Ok(());
        }
        if self.transition.is_none() && scene_id == self.program_scene_id {
            return Ok(());
        }
        self.mark_preview_dirty();
        self.preview_scene_id = scene_id.to_string();
        self.take_transition()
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
        let base = if self.profile.studio_mode || self.transition.is_some() {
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
        if self.profile.studio_mode {
            self.preview_scene_id = resolved.clone();
            if cut {
                self.cut_to(&resolved);
            } else {
                self.take_transition()?;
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
            if !cut && self.transition.is_none() && resolved == self.program_scene_id {
                return Ok(name);
            }
            self.preview_scene_id = resolved.clone();
            if cut {
                self.cut_to(&resolved);
            } else {
                self.take_transition()?;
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

    pub fn cut_to_preview(&mut self) {
        let id = self.preview_scene_id.clone();
        self.cut_to(&id);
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
