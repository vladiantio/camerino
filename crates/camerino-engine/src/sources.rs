use super::*;

impl Engine {
    pub fn request_portal(
        &mut self,
        source_id: String,
        kind: PortalSource,
        restore_token: Option<String>,
    ) {
        if !self.sources.contains_key(&source_id) {
            let Some(src) = self.profile.source(&source_id).cloned() else {
                self.emit(EngineEvent::Error("Source not found".to_string()));
                return;
            };
            if !src.shuts_down_when_not_visible() {
                self.emit(EngineEvent::Error("Source not found".to_string()));
                return;
            }
            let profile = self.profile.clone();
            let fp = Self::kind_fingerprint(&src.kind, &profile.canvas);
            let rt = self.create_runtime(&src, &profile, fp);
            self.sources.insert(source_id.clone(), rt);
        }
        self.portal_selection_pending.insert(source_id.clone());
        if let Some(rt) = self.sources.get_mut(&source_id) {
            if let Some(stop) = rt.portal_stop.take() {
                let _ = stop.send(());
            }
            rt.capture = None;
            rt.token = restore_token.clone();
            rt.capture_status = "Selecting source…".to_string();
        }
        portal::request_screencast(kind, restore_token, source_id, self.portal_tx.clone());
    }

    pub fn select_portal_source(&mut self, source_id: &str) -> Result<(), String> {
        let Some(src) = self.profile.source(source_id) else {
            return Err("Source not found".to_string());
        };
        let kind = match src.kind {
            SourceKind::Monitor { .. } => PortalSource::Monitor,
            SourceKind::Window { .. } => PortalSource::Window,
            _ => return Err("Source is not a Monitor or Window".to_string()),
        };
        self.request_portal(source_id.to_string(), kind, None);
        Ok(())
    }

    pub(crate) fn create_capture(
        &mut self,
        target_id: Option<u32>,
        target_object: &str,
        remote_fd: Option<i32>,
        fixed_format: Option<(u32, u32, u32)>,
        prefer_cpu: bool,
    ) -> Result<CaptureRuntime, String> {
        let latest = Arc::new(Mutex::new(CaptureLatest {
            data: Vec::new(),
            dma: None,
            width: 0,
            height: 0,
            format_code: 0,
            generation: 0,
        }));
        let hint_w = self.profile.canvas.width.max(640);
        let hint_h = self.profile.canvas.height.max(360);
        let wanted = Arc::new(AtomicBool::new(true));
        let cb_latest = latest.clone();
        let dma_latest = latest.clone();
        let cb_wanted = wanted.clone();
        let dma_wanted = wanted.clone();
        let modifiers = if prefer_cpu {
            Vec::new()
        } else {
            self.gl.dmabuf_modifiers(0x34325258) // DRM_FORMAT_XRGB8888 (SPA BGRx)
        };
        let capture = self.capture.start_capture(
            camerino_contracts::capture::CaptureRequest {
                remote_fd,
                target_id,
                target_object: target_object.to_string(),
                modifiers,
                width_hint: hint_w,
                height_hint: hint_h,
                fixed_format,
            },
            Box::new(capture_callback_for(cb_latest, cb_wanted)),
            Box::new(dma_capture_callback_for(dma_latest, dma_wanted)),
        )?;
        Ok(CaptureRuntime {
            latest,
            wanted,
            _capture: capture,
            uploaded_generation: 0,
            import_error_logged: false,
            prefer_cpu,
            target_id,
            target_object: target_object.to_string(),
            fixed_format,
        })
    }

    /// Reconnects a camera capture with or without DMA-BUF modifiers. Portal
    /// captures are never restarted this way.
    pub(crate) fn restart_source_capture(
        &mut self,
        source_id: &str,
        prefer_cpu: bool,
    ) -> Result<(), String> {
        let Some(rt) = self.sources.get(source_id) else {
            return Ok(());
        };
        let Some(cap) = rt.capture.as_ref() else {
            return Ok(());
        };
        if cap.prefer_cpu == prefer_cpu {
            return Ok(());
        }
        let target_id = cap.target_id;
        let target_object = cap.target_object.clone();
        let fixed_format = cap.fixed_format;
        let old_prefer_cpu = cap.prefer_cpu;
        if let Some(rt) = self.sources.get_mut(source_id) {
            rt.capture = None;
        }
        match self.create_capture(target_id, &target_object, None, fixed_format, prefer_cpu) {
            Ok(capture) => {
                if let Some(rt) = self.sources.get_mut(source_id) {
                    rt.capture = Some(capture);
                    rt.capture_status = "Capturing".to_string();
                }
                Ok(())
            }
            Err(e) => {
                if let Ok(restored) = self.create_capture(
                    target_id,
                    &target_object,
                    None,
                    fixed_format,
                    old_prefer_cpu,
                ) {
                    if let Some(rt) = self.sources.get_mut(source_id) {
                        rt.capture = Some(restored);
                        rt.capture_status = "Capturing".to_string();
                    }
                } else if let Some(rt) = self.sources.get_mut(source_id) {
                    rt.capture_status = format!("Capture error: {e}");
                }
                Err(e)
            }
        }
    }

    pub(crate) fn start_capture_for(
        &mut self,
        src: &SourceConfig,
        target_id: Option<u32>,
        target_object: &str,
        remote_fd: Option<i32>,
    ) {
        match self.create_capture(target_id, target_object, remote_fd, None, false) {
            Ok(capture) => {
                if let Some(rt) = self.sources.get_mut(&src.id) {
                    rt.capture = Some(capture);
                    rt.capture_status = "Capturing".to_string();
                }
            }
            Err(e) => {
                self.emit(EngineEvent::Error(format!(
                    "Capture failed for '{}': {e}",
                    src.name
                )));
                if let Some(rt) = self.sources.get_mut(&src.id) {
                    rt.capture_status = format!("Capture error: {e}");
                }
            }
        }
    }

    pub(crate) fn poll_portal(&mut self) {
        loop {
            let event = match self.portal_rx.try_recv() {
                Ok(e) => e,
                Err(_) => break,
            };
            match event {
                PortalEvent::Finished { user_id, result } => {
                    self.portal_selection_pending.remove(&user_id);
                    match result {
                        Ok(started) => self.handle_portal_started(user_id, started),
                        Err(e) => {
                            let mut clear_token = false;
                            if let Some(rt) = self.sources.get_mut(&user_id) {
                                let had_token = rt.token.is_some();
                                rt.capture_status = format!("Selection failed: {e}");
                                if had_token {
                                    rt.token = None;
                                    clear_token = true;
                                }
                            }
                            if clear_token {
                                self.events.push(EngineEvent::SourceToken {
                                    source_id: user_id.clone(),
                                    token: None,
                                });
                            }
                            self.emit(EngineEvent::Error(format!(
                                "Screen capture selection failed: {e}"
                            )));
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn handle_portal_started(&mut self, source_id: String, started: PortalStarted) {
        let Some(src) = self.profile.source(&source_id).cloned() else {
            let _ = started.session_stop.send(());
            return;
        };
        let PortalStarted {
            fd,
            node_id,
            serial,
            width,
            height,
            restore_token,
            session_stop,
        } = started;
        if let Some(rt) = self.sources.get_mut(&source_id) {
            rt.token = restore_token.clone();
            rt.portal_stop = Some(session_stop);
        }
        let fd_raw = {
            use std::os::fd::AsRawFd;
            fd.as_raw_fd()
        };
        let (target_id, target_object) = match serial {
            Some(serial) => (None, serial.to_string()),
            None => (Some(node_id), String::new()),
        };
        self.start_capture_for(&src, target_id, &target_object, Some(fd_raw));
        drop(fd);
        if restore_token.is_some() {
            self.events.push(EngineEvent::SourceToken {
                source_id,
                token: restore_token,
            });
        } else {
            self.emit(EngineEvent::Info(format!(
                "Capture started ({}×{})",
                width, height
            )));
        }
    }
}
