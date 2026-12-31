use super::*;
use camerino_model::config::BackgroundRemovalModel;
use camerino_vision::{Model as VisionModel, Session};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};

const MODNET_MIN_INTERVAL: Duration = Duration::from_micros(66_700);

fn vision_model(model: BackgroundRemovalModel) -> VisionModel {
    match model {
        BackgroundRemovalModel::MediaPipe => VisionModel::MediaPipe,
        BackgroundRemovalModel::ModNet => VisionModel::ModNet,
    }
}

pub(crate) struct ModnetDownload {
    pub(crate) result: Arc<Mutex<Option<Result<PathBuf, String>>>>,
    pub(crate) thread: Option<std::thread::JoinHandle<()>>,
}

pub(crate) struct ModelInput {
    pub(crate) generation: u64,
    pub(crate) rgb: Vec<u8>,
    pub(crate) luma: f32,
}

#[derive(Default)]
pub(crate) struct MaskOutput {
    pub(crate) generation: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) data: Vec<u8>,
    pub(crate) luma: f32,
    pub(crate) error: Option<String>,
}

pub(crate) struct BackgroundWorker {
    pending: Arc<(Mutex<Option<ModelInput>>, Condvar)>,
    output: Arc<Mutex<MaskOutput>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl BackgroundWorker {
    pub(crate) fn spawn(session: Arc<Mutex<Session>>, model: VisionModel) -> Self {
        let pending: Arc<(Mutex<Option<ModelInput>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        let output = Arc::new(Mutex::new(MaskOutput::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let min_interval = (model == VisionModel::ModNet).then_some(MODNET_MIN_INTERVAL);
        let worker_pending = pending.clone();
        let worker_output = output.clone();
        let worker_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("camerino-bg".to_string())
            .spawn(move || {
                let mut next_allowed: Option<Instant> = None;
                loop {
                    let frame = {
                        let (lock, cv) = &*worker_pending;
                        let mut guard = lock.lock().unwrap();
                        loop {
                            if worker_stop.load(Ordering::Acquire) {
                                break None;
                            }
                            if guard.is_none() {
                                let (next, _) =
                                    cv.wait_timeout(guard, Duration::from_millis(100)).unwrap();
                                guard = next;
                                continue;
                            }
                            if let Some(deadline) = next_allowed {
                                let now = Instant::now();
                                if now < deadline {
                                    let wait = (deadline - now).min(Duration::from_millis(100));
                                    let (next, _) = cv.wait_timeout(guard, wait).unwrap();
                                    guard = next;
                                    continue;
                                }
                            }
                            match guard.take() {
                                Some(frame) => break Some(frame),
                                None => continue,
                            }
                        }
                    };
                    let Some(frame) = frame else {
                        break;
                    };
                    if let Some(interval) = min_interval {
                        next_allowed = Some(Instant::now() + interval);
                    }
                    let result = {
                        let mut sess = session.lock().unwrap();
                        sess.segment_rgb(&frame.rgb)
                    };
                    match result {
                        Ok(mask) => {
                            let mut out = worker_output.lock().unwrap();
                            out.generation = frame.generation;
                            out.width = mask.width;
                            out.height = mask.height;
                            out.data = mask.data;
                            out.luma = frame.luma;
                            out.error = None;
                        }
                        Err(e) => {
                            let mut out = worker_output.lock().unwrap();
                            out.error = Some(e);
                            break;
                        }
                    }
                }
            })
            .expect("failed to spawn background removal worker");
        Self {
            pending,
            output,
            stop,
            thread: Some(thread),
        }
    }

    pub(crate) fn submit(&self, input: ModelInput) {
        let (lock, cv) = &*self.pending;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(input);
            cv.notify_one();
        }
    }

    pub(crate) fn output(&self) -> Arc<Mutex<MaskOutput>> {
        self.output.clone()
    }
}

impl Drop for BackgroundWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let (lock, cv) = &*self.pending;
        if let Ok(mut guard) = lock.lock() {
            *guard = None;
        }
        cv.notify_all();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Default)]
pub(crate) struct BackgroundState {
    pub(crate) active: bool,
    pub(crate) model: Option<VisionModel>,
    pub(crate) worker: Option<BackgroundWorker>,
    pub(crate) mask_texture: u32,
    pub(crate) mask_width: u32,
    pub(crate) mask_height: u32,
    pub(crate) mask_generation: u64,
    pub(crate) fed_generation: u64,
    pub(crate) epoch: u64,
    pub(crate) luma: f32,
    pub(crate) downloading: bool,
    pub(crate) error: Option<String>,
    pub(crate) error_reported: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct BackgroundMaskSample {
    pub(crate) texture: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) generation: u64,
    pub(crate) epoch: u64,
    pub(crate) luma: f32,
}

impl BackgroundState {
    pub(crate) fn stop(&mut self, gl: &GlEngine) {
        self.worker = None;
        self.model = None;
        self.downloading = false;
        if self.mask_texture != 0 {
            gl.texture_destroy(self.mask_texture);
            self.mask_texture = 0;
        }
        self.mask_width = 0;
        self.mask_height = 0;
        self.mask_generation = 0;
        self.fed_generation = 0;
        self.luma = 0.0;
    }

    pub(crate) fn mask_sample(&self) -> Option<BackgroundMaskSample> {
        if self.mask_texture == 0 || self.mask_width == 0 || self.mask_height == 0 {
            return None;
        }
        if self.error.is_some() {
            return None;
        }
        Some(BackgroundMaskSample {
            texture: self.mask_texture,
            width: self.mask_width,
            height: self.mask_height,
            generation: self.mask_generation,
            epoch: self.epoch,
            luma: self.luma,
        })
    }
}

#[derive(Default)]
pub(crate) struct BackgroundMaskState {
    pub(crate) targets: Option<[GlTarget; 2]>,
    pub(crate) current: usize,
    pub(crate) last_mask_generation: u64,
    pub(crate) last_epoch: u64,
    pub(crate) last_luma: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct BackgroundFilterInput {
    pub(crate) mask: BackgroundMaskSample,
    pub(crate) feather: f32,
    pub(crate) smoothing: f32,
}

fn sample_rgb(data: &[u8], width: usize, x: usize, y: usize, bgra: bool) -> [f32; 3] {
    let i = (y * width + x) * 4;
    if bgra {
        [data[i + 2] as f32, data[i + 1] as f32, data[i] as f32]
    } else {
        [data[i] as f32, data[i + 1] as f32, data[i + 2] as f32]
    }
}

pub(crate) fn downscale_to_model_rgb(
    data: &[u8],
    width: u32,
    height: u32,
    bgra: bool,
    model: VisionModel,
) -> Option<(Vec<u8>, f32)> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || data.len() < w * h * 4 {
        return None;
    }
    let out_w = model.input_width() as usize;
    let out_h = model.input_height() as usize;
    let mut rgb = vec![0u8; model.rgb_bytes()];
    let mut luma_sum = 0.0_f32;
    for oy in 0..out_h {
        let sy =
            ((oy as f32 + 0.5) * height as f32 / out_h as f32 - 0.5).clamp(0.0, h as f32 - 1.0);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(h - 1);
        let fy = sy - y0 as f32;
        for ox in 0..out_w {
            let sx =
                ((ox as f32 + 0.5) * width as f32 / out_w as f32 - 0.5).clamp(0.0, w as f32 - 1.0);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(w - 1);
            let fx = sx - x0 as f32;
            let p00 = sample_rgb(data, w, x0, y0, bgra);
            let p10 = sample_rgb(data, w, x1, y0, bgra);
            let p01 = sample_rgb(data, w, x0, y1, bgra);
            let p11 = sample_rgb(data, w, x1, y1, bgra);
            let mut out = [0u8; 3];
            for c in 0..3 {
                let top = p00[c] * (1.0 - fx) + p10[c] * fx;
                let bot = p01[c] * (1.0 - fx) + p11[c] * fx;
                let value = top * (1.0 - fy) + bot * fy;
                out[c] = value.round().clamp(0.0, 255.0) as u8;
            }
            let idx = (oy * out_w + ox) * 3;
            rgb[idx] = out[0];
            rgb[idx + 1] = out[1];
            rgb[idx + 2] = out[2];
            luma_sum += 0.2126 * out[0] as f32 + 0.7152 * out[1] as f32 + 0.0722 * out[2] as f32;
        }
    }
    let luma = luma_sum / (out_w * out_h) as f32 / 255.0;
    Some((rgb, luma))
}

impl Engine {
    pub(crate) fn apply_background_mask(
        &self,
        source_id: &str,
        input: BackgroundFilterInput,
        src: &GlTarget,
        dst: &GlTarget,
    ) -> bool {
        let mask = input.mask;
        let mut states = self.background_state.borrow_mut();
        let state = states.entry(source_id.to_string()).or_default();
        let need_targets = state.targets.as_ref().is_none_or(|targets| {
            targets[0].width != mask.width || targets[0].height != mask.height
        });
        if need_targets {
            match (
                self.gl
                    .target_new_format(mask.width, mask.height, TARGET_R8),
                self.gl
                    .target_new_format(mask.width, mask.height, TARGET_R8),
            ) {
                (Some(a), Some(b)) => {
                    state.targets = Some([a, b]);
                    state.current = 1;
                    state.last_mask_generation = 0;
                    state.last_epoch = 0;
                }
                _ => return false,
            }
        }
        let reset = state.last_epoch != mask.epoch || state.last_mask_generation == 0;
        let new_frame = reset || state.last_mask_generation != mask.generation;
        if new_frame {
            let prev = state.current;
            let next = 1 - prev;
            let k_base = 1.0 - (input.smoothing.clamp(0.0, 100.0) / 100.0) * 0.9;
            let luma_delta = if reset {
                0.0
            } else {
                (mask.luma - state.last_luma).abs()
            };
            let k = (k_base + luma_delta * 1.5).clamp(0.0, 1.0);
            let Some(targets) = state.targets.as_mut() else {
                return false;
            };
            let (prev_target, next_target) = if prev == 0 {
                let (left, right) = targets.split_at_mut(1);
                (&left[0], &mut right[0])
            } else {
                let (left, right) = targets.split_at_mut(1);
                (&right[0], &mut left[0])
            };
            self.gl.filter_mask_ema(
                next_target,
                src,
                mask.texture,
                prev_target.texture_id(),
                k,
                reset,
            );
            state.current = next;
            state.last_mask_generation = mask.generation;
            state.last_epoch = mask.epoch;
            state.last_luma = mask.luma;
        }
        let Some(mask_texture) = state
            .targets
            .as_ref()
            .map(|targets| targets[state.current].texture_id())
        else {
            return false;
        };
        self.gl
            .filter_apply_mask(dst, src, mask_texture, input.feather);
        true
    }

    fn ensure_vision_session(&mut self, model: VisionModel) -> Result<Arc<Mutex<Session>>, String> {
        if let Some(session) = self.vision_sessions.get(&model) {
            return Ok(session.clone());
        }
        match Session::new(model) {
            Ok(session) => {
                let session = Arc::new(Mutex::new(session));
                self.vision_sessions.insert(model, session.clone());
                Ok(session)
            }
            Err(e) => Err(e),
        }
    }

    fn start_modnet_download(&mut self) {
        if self.modnet_download.is_some() {
            return;
        }
        let result: Arc<Mutex<Option<Result<PathBuf, String>>>> = Arc::new(Mutex::new(None));
        let worker_result = result.clone();
        let thread = std::thread::Builder::new()
            .name("camerino-model".to_string())
            .spawn(move || {
                let outcome = camerino_vision::download_modnet(false);
                if let Ok(mut guard) = worker_result.lock() {
                    *guard = Some(outcome);
                }
            });
        let thread = match thread {
            Ok(thread) => Some(thread),
            Err(e) => {
                if let Ok(mut guard) = result.lock() {
                    *guard = Some(Err(format!("failed to spawn download thread: {e}")));
                }
                None
            }
        };
        self.modnet_download = Some(ModnetDownload { result, thread });
    }

    fn poll_modnet_download(&mut self) {
        let outcome = match self.modnet_download.as_ref() {
            Some(job) => match job.result.lock() {
                Ok(mut guard) => guard.take(),
                Err(_) => Some(Err("MODNet model download failed".to_string())),
            },
            None => return,
        };
        let Some(outcome) = outcome else {
            return;
        };
        if let Some(mut job) = self.modnet_download.take() {
            if let Some(thread) = job.thread.take() {
                let _ = thread.join();
            }
        }
        let waiting_ids: Vec<String> = self
            .sources
            .iter()
            .filter(|(_, rt)| {
                rt.background.active
                    && rt.background.model == Some(VisionModel::ModNet)
                    && rt.background.downloading
            })
            .map(|(id, _)| id.clone())
            .collect();
        match outcome {
            Ok(_) => {
                if waiting_ids.is_empty() {
                    return;
                }
                let session = self.ensure_vision_session(VisionModel::ModNet);
                for id in waiting_ids {
                    if let Some(rt) = self.sources.get_mut(&id) {
                        rt.background.downloading = false;
                        rt.background.error = None;
                        rt.background.error_reported = false;
                        match &session {
                            Ok(session) => {
                                rt.background.worker = Some(BackgroundWorker::spawn(
                                    session.clone(),
                                    VisionModel::ModNet,
                                ));
                            }
                            Err(e) => {
                                rt.background.error =
                                    Some(format!("MODNet model unavailable: {e}"));
                                rt.background.error_reported = false;
                            }
                        }
                    }
                }
                self.mark_preview_dirty();
                self.program_target_fresh = false;
            }
            Err(e) => {
                for id in waiting_ids {
                    if let Some(rt) = self.sources.get_mut(&id) {
                        rt.background.downloading = false;
                        rt.background.error = Some(format!("Failed to download MODNet model: {e}"));
                        rt.background.error_reported = false;
                    }
                }
            }
        }
        let used: HashSet<VisionModel> = self
            .sources
            .values()
            .filter(|rt| rt.background.worker.is_some())
            .filter_map(|rt| rt.background.model)
            .collect();
        self.vision_sessions.retain(|model, _| used.contains(model));
    }

    pub(crate) fn sync_background_removal(&mut self, profile: &Profile) {
        self.background_state
            .borrow_mut()
            .retain(|source_id, _| profile.uses_background_removal(source_id));
        let camera_ids: Vec<String> = profile
            .sources
            .iter()
            .filter(|source| matches!(source.kind, SourceKind::Camera { .. }))
            .map(|source| source.id.clone())
            .collect();
        let gl = Rc::clone(&self.gl);
        for id in camera_ids {
            let desired_model = profile
                .background_removal_config(&id)
                .map(|config| vision_model(config.model));
            let Some(rt) = self.sources.get(&id) else {
                continue;
            };
            let active = rt.background.active;
            if desired_model == rt.background.model && active {
                continue;
            }
            if desired_model.is_none() && !active {
                continue;
            }
            if let Some(model) = desired_model {
                let was_active = active;
                self.background_epoch = self.background_epoch.wrapping_add(1).max(1);
                let epoch = self.background_epoch;
                if let Some(rt) = self.sources.get_mut(&id) {
                    rt.background.stop(&gl);
                    rt.background.active = true;
                    rt.background.model = Some(model);
                    rt.background.error = None;
                    rt.background.error_reported = false;
                    rt.background.epoch = epoch;
                }
                let mut error: Option<String> = None;
                if !was_active {
                    if let Err(e) = self.restart_source_capture(&id, true) {
                        error = Some(format!("Failed to switch camera to CPU capture: {e}"));
                    }
                }
                if error.is_none() {
                    if model == VisionModel::ModNet && !camerino_vision::modnet_model_present() {
                        if let Some(rt) = self.sources.get_mut(&id) {
                            rt.background.downloading = true;
                        }
                        self.start_modnet_download();
                    } else {
                        match self.ensure_vision_session(model) {
                            Ok(session) => {
                                if let Some(rt) = self.sources.get_mut(&id) {
                                    rt.background.worker =
                                        Some(BackgroundWorker::spawn(session, model));
                                }
                            }
                            Err(e) => {
                                error = Some(match model {
                                    VisionModel::MediaPipe => {
                                        format!("ONNX Runtime unavailable: {e}")
                                    }
                                    VisionModel::ModNet => {
                                        format!("MODNet model unavailable: {e}")
                                    }
                                });
                            }
                        }
                    }
                }
                if let Some(error) = error {
                    if let Some(rt) = self.sources.get_mut(&id) {
                        rt.background.error = Some(error);
                    }
                }
            } else {
                if let Some(rt) = self.sources.get_mut(&id) {
                    rt.background.stop(&gl);
                    rt.background.active = false;
                    rt.background.error = None;
                    rt.background.error_reported = false;
                    rt.background.epoch = 0;
                }
                if let Err(e) = self.restart_source_capture(&id, false) {
                    log::warn!("failed to restore camera capture for '{id}': {e}");
                }
            }
        }
        let used: HashSet<VisionModel> = self
            .sources
            .values()
            .filter(|rt| rt.background.worker.is_some())
            .filter_map(|rt| rt.background.model)
            .collect();
        self.vision_sessions.retain(|model, _| used.contains(model));
        self.check_background_errors();
    }

    pub(crate) fn check_background_errors(&mut self) {
        self.poll_modnet_download();
        let ids: Vec<String> = self.sources.keys().cloned().collect();
        let mut newly_reported = false;
        for id in ids {
            if let Some(rt) = self.sources.get_mut(&id) {
                if rt.background.error.is_none() {
                    if let Some(worker) = rt.background.worker.as_ref() {
                        if let Ok(out) = worker.output().lock() {
                            if let Some(err) = out.error.clone() {
                                rt.background.error = Some(err);
                                newly_reported = true;
                            }
                        }
                    }
                }
            }
            let Some(rt) = self.sources.get_mut(&id) else {
                continue;
            };
            let Some(err) = rt.background.error.clone() else {
                continue;
            };
            if rt.background.error_reported {
                continue;
            }
            rt.background.error_reported = true;
            let name = self
                .profile
                .source(&id)
                .map(|source| source.name.clone())
                .unwrap_or_else(|| id.clone());
            self.emit(EngineEvent::Error(format!(
                "Background Removal '{name}': {err}"
            )));
            newly_reported = true;
        }
        if newly_reported {
            self.mark_preview_dirty();
            self.program_target_fresh = false;
        }
    }

    pub fn background_removal_status(&self, source_id: &str) -> Option<String> {
        self.sources.get(source_id).and_then(|rt| {
            if let Some(error) = &rt.background.error {
                Some(error.clone())
            } else if rt.background.downloading {
                Some("Downloading MODNet model…".to_string())
            } else {
                None
            }
        })
    }

    pub fn background_removal_downloading(&self, source_id: &str) -> bool {
        self.sources
            .get(source_id)
            .is_some_and(|rt| rt.background.downloading)
    }

    pub(crate) fn background_filter_input(&self, source_id: &str) -> Option<BackgroundFilterInput> {
        let source = self.profile.source(source_id)?;
        let SourceKind::Camera {
            background_removal, ..
        } = &source.kind
        else {
            return None;
        };
        if !background_removal.enabled {
            return None;
        }
        let mask = self.sources.get(source_id)?.background.mask_sample()?;
        Some(BackgroundFilterInput {
            mask,
            feather: background_removal.feather,
            smoothing: background_removal.smoothing,
        })
    }

    pub(crate) fn background_pending(&self) -> bool {
        let needed = self.active_video_sources();
        self.sources.iter().any(|(id, rt)| {
            if !needed.contains(id) || rt.background.error.is_some() {
                return false;
            }
            if let Some(worker) = rt.background.worker.as_ref() {
                if let Ok(out) = worker.output().lock() {
                    return !out.data.is_empty() && out.generation != rt.background.mask_generation;
                }
            }
            false
        })
    }

    pub(crate) fn feed_background_frames(&mut self) {
        let needed = self.active_video_sources();
        let ids: Vec<String> = self.sources.keys().cloned().collect();
        enum Feed {
            Frame {
                generation: u64,
                rgb: Vec<u8>,
                luma: f32,
            },
            DmaBuffer {
                generation: u64,
            },
            None,
        }
        for id in ids {
            if !needed.contains(&id) {
                continue;
            }
            let feed = {
                let Some(rt) = self.sources.get_mut(&id) else {
                    continue;
                };
                if rt.background.worker.is_none() {
                    continue;
                }
                let Some(model) = rt.background.model else {
                    continue;
                };
                let Some(cap) = rt.capture.as_ref() else {
                    continue;
                };
                let l = cap.latest.lock().unwrap();
                if l.generation == rt.background.fed_generation || l.width == 0 || l.height == 0 {
                    Feed::None
                } else if !l.data.is_empty() && l.dma.is_none() {
                    match downscale_to_model_rgb(
                        &l.data,
                        l.width,
                        l.height,
                        l.format_code == 0,
                        model,
                    ) {
                        Some((rgb, luma)) => Feed::Frame {
                            generation: l.generation,
                            rgb,
                            luma,
                        },
                        None => Feed::None,
                    }
                } else if l.dma.is_some() {
                    Feed::DmaBuffer {
                        generation: l.generation,
                    }
                } else {
                    Feed::None
                }
            };
            match feed {
                Feed::Frame {
                    generation,
                    rgb,
                    luma,
                } => {
                    if let Some(rt) = self.sources.get_mut(&id) {
                        rt.background.fed_generation = generation;
                        if let Some(worker) = rt.background.worker.as_ref() {
                            worker.submit(ModelInput {
                                generation,
                                rgb,
                                luma,
                            });
                        }
                    }
                }
                Feed::DmaBuffer { generation } => {
                    if let Some(rt) = self.sources.get_mut(&id) {
                        rt.background.fed_generation = generation;
                        if rt.background.error.is_none() {
                            rt.background.error = Some(
                                "camera delivered DMA-BUF frames; CPU frames are required"
                                    .to_string(),
                            );
                            rt.background.error_reported = false;
                        }
                    }
                }
                Feed::None => {}
            }
        }
    }

    pub(crate) fn upload_background_masks(&mut self) -> bool {
        let needed = self.active_video_sources();
        let gl = Rc::clone(&self.gl);
        let ids: Vec<String> = self.sources.keys().cloned().collect();
        let mut uploaded = false;
        for id in ids {
            if !needed.contains(&id) {
                continue;
            }
            let mask = {
                let Some(rt) = self.sources.get_mut(&id) else {
                    continue;
                };
                if rt.background.error.is_some() {
                    continue;
                }
                let Some(worker) = rt.background.worker.as_ref() else {
                    continue;
                };
                let output = worker.output();
                let Ok(out) = output.lock() else {
                    continue;
                };
                if out.error.is_some()
                    || out.data.is_empty()
                    || out.generation == rt.background.mask_generation
                {
                    None
                } else {
                    Some((
                        out.generation,
                        out.width,
                        out.height,
                        out.data.clone(),
                        out.luma,
                    ))
                }
            };
            let Some((generation, width, height, data, luma)) = mask else {
                continue;
            };
            let Some(rt) = self.sources.get_mut(&id) else {
                continue;
            };
            if rt.background.mask_texture != 0
                && rt.background.mask_width == width
                && rt.background.mask_height == height
            {
                gl.texture_update_r8(rt.background.mask_texture, width, height, &data);
            } else {
                if rt.background.mask_texture != 0 {
                    gl.texture_destroy(rt.background.mask_texture);
                }
                rt.background.mask_texture = gl.texture_create_r8(width, height, &data);
                rt.background.mask_width = width;
                rt.background.mask_height = height;
            }
            rt.background.mask_generation = generation;
            rt.background.luma = luma;
            uploaded = true;
        }
        uploaded
    }

    pub(crate) fn upload_background_frames_and_masks(&mut self) -> bool {
        self.feed_background_frames();
        let uploaded = self.upload_background_masks();
        self.check_background_errors();
        uploaded
    }
}
