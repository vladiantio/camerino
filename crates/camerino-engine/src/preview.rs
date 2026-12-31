use super::*;

impl Engine {
    pub fn read_preview(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.gl.make_current();
        let w = self.preview_target.width;
        let h = self.preview_target.height;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        if self.gl.read_target(&self.preview_target, &mut buf) {
            Some((buf, w, h))
        } else {
            None
        }
    }

    pub fn export_preview_dmabuf(&mut self) -> Result<ExportedPreview, PreviewExportError> {
        self.gl.make_current();
        self.preview_ring.export(&self.preview_target)
    }

    pub fn export_program_preview_dmabuf(&mut self) -> Result<ExportedPreview, PreviewExportError> {
        self.gl.make_current();
        self.program_preview_ring
            .export(&self.program_preview_target)
    }

    pub fn read_program_preview(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.gl.make_current();
        let w = self.program_preview_target.width;
        let h = self.program_preview_target.height;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        if self.gl.read_target(&self.program_preview_target, &mut buf) {
            Some((buf, w, h))
        } else {
            None
        }
    }

    /// Renders the Program signal into the dedicated web preview target.
    /// The target only exists while at least one web viewer is connected.
    /// Returns true when the target content changed and should be re-encoded.
    pub fn render_web_preview(&mut self, active: bool) -> bool {
        if self.web_preview_active != active {
            self.web_preview_active = active;
            self.update_source_activity();
        }
        if !active {
            if self.web_preview_target.is_some() {
                self.web_preview_target = None;
                self.web_preview_dirty = true;
                self.web_browser_seen.clear();
            }
            return false;
        }
        let needed = self.update_source_activity();
        self.gl.make_current();
        if self.web_preview_target.is_none() {
            let cw = self.profile.canvas.width.max(2);
            let ch = self.profile.canvas.height.max(2);
            let (ww, wh) = web_preview_dims(cw, ch, self.web_preview_max);
            self.web_preview_target = Some(self.gl.target_new(ww, wh));
            self.web_preview_dirty = true;
            self.web_browser_seen.clear();
        }
        let mut browser_changed = false;
        let mut browser_updates: Vec<(String, u64)> = Vec::new();
        for (id, rt) in &self.sources {
            if !needed.contains(id) {
                continue;
            }
            if let Some(b) = rt.browser.as_ref() {
                if let Ok(gpu) = b.shared.try_borrow() {
                    let seen = self.web_browser_seen.get(id).copied();
                    if seen != Some(gpu.seq) {
                        browser_changed = true;
                    }
                    browser_updates.push((id.clone(), gpu.seq));
                }
            }
        }
        let transition_active = self.transition.is_some();
        let pending = self.has_pending_frames();
        if !self.web_preview_dirty && !pending && !browser_changed && !transition_active {
            return false;
        }
        if self.upload_pending_frames() {
            self.web_preview_dirty = true;
        }
        self.update_stinger_texture();
        let profile = self.profile.clone();
        let cw = profile.canvas.width.max(2);
        let ch = profile.canvas.height.max(2);
        let now = self.clock.now();
        let transition_info = self.transition_render_info(now);
        if transition_info.is_some() {
            self.update_audio_scene_mix(now);
        }
        let target = self
            .web_preview_target
            .as_ref()
            .expect("web preview target exists");
        let scale = target.width as f32 / cw as f32;
        if let Some((kind, dir, t, elapsed_ms, point_ms, _duration)) = transition_info {
            let (from_id, to_id) = self.transition_scene_ids();
            self.render_transition_scene_pair(&profile, &from_id, &to_id);
            self.composite_transition_preview(
                target, kind, dir, t, elapsed_ms, point_ms, cw, ch, scale,
            );
        } else if self.has_active_outputs() && self.program_target_fresh {
            self.gl.bind_target(Some(target));
            self.gl.draw_target_ex(
                target,
                &self.program_target,
                0.0,
                0.0,
                target.width as f32,
                target.height as f32,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                FLAG_COPY | FLAG_FLIP | FLAG_OPAQUE,
                1.0,
            );
        } else {
            let program_scene_id = self.program_scene_id.clone();
            if let Some(scene) = profile.scene(&program_scene_id).cloned() {
                self.render_scene(&scene, target, scale);
            } else {
                self.gl.bind_target(Some(target));
                self.gl.clear(0.0, 0.0, 0.0, 1.0);
            }
        }
        self.web_preview_dirty = false;
        for (id, seq) in browser_updates {
            self.web_browser_seen.insert(id, seq);
        }
        true
    }

    pub fn read_web_preview(&mut self) -> Option<(Vec<u8>, u32, u32)> {
        self.gl.make_current();
        let target = self.web_preview_target.as_ref()?;
        let w = target.width;
        let h = target.height;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        if self.gl.read_target(target, &mut buf) {
            Some((buf, w, h))
        } else {
            None
        }
    }
}
