use super::*;

impl Engine {
    pub fn has_active_outputs(&self) -> bool {
        self.recording.is_some() || self.stream.is_some()
    }

    /// Frames per second actually rendered and handed to active outputs over
    /// the last second (not the configured Canvas FPS).
    pub fn measured_output_fps(&self, now: Instant) -> f64 {
        self.output_fps.measured(now)
    }

    pub(crate) fn shared_output_active(&self) -> bool {
        self.stream.is_some()
            || matches!(
                &self.recording,
                Some(RecordingHandle {
                    mode: RecordingMode::Shared(state),
                    ..
                }) if state.segment.is_some()
            )
    }

    pub(crate) fn dispatch_output_frame(
        &self,
        spec: &YuvConversionSpec,
        frame: &Arc<VideoFrame>,
    ) -> bool {
        let mut delivered = false;
        if let Some(RecordingHandle {
            mode: RecordingMode::Own(handle),
            ..
        }) = self.recording.as_ref()
        {
            if !handle.is_paused() && handle.conversion == *spec {
                handle.send_video(frame.clone());
                delivered = true;
            }
        }
        if let Some(encoder) = self.shared_encoder.as_ref() {
            if self.shared_output_active() && encoder.spec().conversion() == *spec {
                encoder.send_video(frame.clone());
                delivered = true;
            }
        }
        delivered
    }

    pub(crate) fn poll_output_converters(&mut self) -> bool {
        let gl = Rc::clone(&self.gl);
        let mut ready: Vec<(YuvConversionSpec, Arc<VideoFrame>)> = Vec::new();
        for (spec, converter) in self.yuv_converters.iter_mut() {
            for frame in converter.poll_ready(&gl) {
                ready.push((*spec, frame));
            }
        }
        let mut delivered = false;
        for (spec, frame) in ready {
            delivered |= self.dispatch_output_frame(&spec, &frame);
        }
        delivered
    }

    pub(crate) fn flush_output_converters(&mut self, specs: &[YuvConversionSpec]) -> bool {
        let gl = Rc::clone(&self.gl);
        let mut ready: Vec<(YuvConversionSpec, Arc<VideoFrame>)> = Vec::new();
        for (spec, converter) in self.yuv_converters.iter_mut() {
            if specs.contains(spec) {
                for frame in converter.flush(&gl, OUTPUT_READBACK_FLUSH_TIMEOUT) {
                    ready.push((*spec, frame));
                }
            }
        }
        let mut delivered = false;
        for (spec, frame) in ready {
            delivered |= self.dispatch_output_frame(&spec, &frame);
        }
        delivered
    }

    pub(crate) fn clear_output_converters_if_idle(&mut self) {
        if !self.has_active_outputs() {
            self.yuv_converters.clear();
        }
    }

    pub(crate) fn recording_track_senders(
        track_channels: &[(String, String)],
        audio_txs: &[Sender<Vec<f32>>],
    ) -> Vec<(String, Sender<Vec<f32>>)> {
        track_channels
            .iter()
            .zip(audio_txs.iter().skip(1))
            .map(|((id, _), tx)| (id.clone(), tx.clone()))
            .collect()
    }

    pub(crate) fn recording_uses_shared_output(&self) -> bool {
        matches!(
            &self.recording,
            Some(RecordingHandle {
                mode: RecordingMode::Shared(_),
                ..
            })
        )
    }

    pub(crate) fn recording_suspends_adaptation(&self) -> bool {
        match &self.recording {
            Some(RecordingHandle {
                mode: RecordingMode::Shared(state),
                ..
            }) => state.segment.is_some() && !self.profile.recording.split_on_stream_bitrate_change,
            _ => false,
        }
    }

    pub(crate) fn active_shared_recording_params(
        &self,
    ) -> Option<(RecordingConfig, Vec<(String, String)>)> {
        match &self.recording {
            Some(RecordingHandle {
                mode: RecordingMode::Shared(state),
                ..
            }) if state.segment.is_some() => {
                Some((state.rec.clone(), state.track_channels.clone()))
            }
            _ => None,
        }
    }

    pub(crate) fn open_shared_recording_segment(
        next_sink_id: &mut u64,
        audio: &AudioEngine,
        recording_sink_id: &mut Option<u64>,
        rec_cfg: &RecordingConfig,
        track_channels: &[(String, String)],
        encoder: &SharedVideoEncoder,
    ) -> Result<RecordingSink, String> {
        let sink_id = *next_sink_id;
        *next_sink_id += 1;
        let sink = output::start_shared_recording_sink(
            rec_cfg,
            track_channels.to_vec(),
            encoder,
            sink_id,
        )?;
        let Some(mixed) = sink.audio_txs.first().cloned() else {
            sink.stop(encoder);
            return Err("Recording audio pipeline missing".to_string());
        };
        let track_senders = Self::recording_track_senders(track_channels, &sink.audio_txs);
        audio.add_output_sink(sink_id, mixed, track_senders);
        *recording_sink_id = Some(sink_id);
        Ok(sink)
    }

    pub(crate) fn close_shared_recording_segment(
        &mut self,
        encoder: &SharedVideoEncoder,
    ) -> Option<PathBuf> {
        let taken = {
            let rec = self.recording.as_mut()?;
            let RecordingMode::Shared(state) = &mut rec.mode else {
                return None;
            };
            let segment = state.segment.take()?;
            state.frozen_elapsed = self.clock.now().saturating_duration_since(state.started_at);
            let path = segment.path.clone();
            rec.kind = OutputKind::Recording { path: path.clone() };
            Some((segment, path))
        };
        if let Some((segment, path)) = taken {
            if let Some(id) = self.recording_sink_id.take() {
                self.audio.remove_output_sink(id);
            }
            segment.stop(encoder);
            Some(path)
        } else {
            None
        }
    }

    pub(crate) fn stop_shared_encoder(&mut self) {
        if let Some(encoder) = self.shared_encoder.take() {
            encoder.stop();
        }
    }

    pub fn start_recording(&mut self) -> Result<PathBuf, String> {
        if self.recording.is_some() {
            return Err("Already recording".to_string());
        }
        let tracks: Vec<(String, String)> = self
            .profile
            .audio_channels
            .iter()
            .map(|c| (c.id.clone(), c.name.clone()))
            .collect();
        if self.profile.recording.use_stream_encoder && self.stream.is_some() {
            let rec_cfg = self.profile.recording.clone();
            let sink_id = self.next_sink_id;
            self.next_sink_id += 1;
            let sink = {
                let encoder = self
                    .shared_encoder
                    .as_ref()
                    .ok_or_else(|| "Shared encoder unavailable".to_string())?;
                output::start_shared_recording_sink(&rec_cfg, tracks.clone(), encoder, sink_id)?
            };
            let path = sink.path.clone();
            let Some(mixed) = sink.audio_txs.first().cloned() else {
                if let Some(encoder) = self.shared_encoder.as_ref() {
                    sink.stop(encoder);
                }
                return Err("Recording audio pipeline missing".to_string());
            };
            let track_senders = Self::recording_track_senders(&tracks, &sink.audio_txs);
            self.audio.add_output_sink(sink_id, mixed, track_senders);
            self.recording_sink_id = Some(sink_id);
            self.recording = Some(RecordingHandle {
                kind: OutputKind::Recording { path: path.clone() },
                clock: self.clock.clone(),
                mode: RecordingMode::Shared(SharedRecordingState {
                    rec: rec_cfg,
                    track_channels: tracks,
                    segment: Some(sink),
                    started_at: self.clock.now(),
                    frozen_elapsed: Duration::ZERO,
                }),
            });
            return Ok(path);
        }
        let handle =
            output::start_recording_with_clock(&self.profile, tracks.clone(), self.clock.clone())?;
        let Some(mixed) = handle.audio_txs.first().cloned() else {
            return Err("Recording audio pipeline missing".to_string());
        };
        let track_senders = Self::recording_track_senders(&tracks, &handle.audio_txs);
        let sink_id = self.next_sink_id;
        self.next_sink_id += 1;
        self.audio.add_output_sink(sink_id, mixed, track_senders);
        self.recording_sink_id = Some(sink_id);
        let OutputKind::Recording { path } = &handle.kind;
        let path = path.clone();
        self.recording = Some(RecordingHandle {
            kind: OutputKind::Recording { path: path.clone() },
            clock: self.clock.clone(),
            mode: RecordingMode::Own(handle),
        });
        Ok(path)
    }

    pub(crate) fn poll_recording_error(&mut self) {
        let error = match &self.recording {
            Some(RecordingHandle {
                mode: RecordingMode::Own(handle),
                ..
            }) => handle.error(),
            Some(RecordingHandle {
                mode: RecordingMode::Shared(state),
                ..
            }) => state.segment.as_ref().and_then(|segment| segment.error()),
            None => None,
        };
        let Some(error) = error else {
            return;
        };
        let Some(handle) = self.recording.take() else {
            return;
        };
        match handle.mode {
            RecordingMode::Own(own) => {
                if let Some(id) = self.recording_sink_id.take() {
                    self.audio.remove_output_sink(id);
                }
                own.stop();
            }
            RecordingMode::Shared(mut state) => {
                if let Some(id) = self.recording_sink_id.take() {
                    self.audio.remove_output_sink(id);
                }
                if let Some(segment) = state.segment.take() {
                    if let Some(encoder) = self.shared_encoder.as_ref() {
                        segment.stop(encoder);
                    }
                }
                if self.stream.is_none() {
                    self.stop_shared_encoder();
                }
            }
        }
        self.clear_output_converters_if_idle();
        self.emit(EngineEvent::Error(format!("Recording failed: {error}")));
    }

    pub fn stop_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(rec_spec) = self.recording.as_ref().and_then(|rec| match &rec.mode {
            RecordingMode::Own(handle) => Some(handle.conversion),
            RecordingMode::Shared(_) => self
                .shared_encoder
                .as_ref()
                .map(|encoder| encoder.spec().conversion()),
        }) else {
            return Err("Not recording".to_string());
        };
        self.flush_output_converters(&[rec_spec]);
        let Some(handle) = self.recording.take() else {
            return Err("Not recording".to_string());
        };
        let result = match handle.mode {
            RecordingMode::Own(own) => {
                if let Some(id) = self.recording_sink_id.take() {
                    self.audio.remove_output_sink(id);
                }
                let OutputKind::Recording { path } = &own.kind;
                let path = path.clone();
                own.stop();
                self.emit(EngineEvent::RecordingSaved(path.clone()));
                Ok(Some(path))
            }
            RecordingMode::Shared(mut state) => {
                if let Some(segment) = state.segment.take() {
                    if let Some(id) = self.recording_sink_id.take() {
                        self.audio.remove_output_sink(id);
                    }
                    let path = segment.path.clone();
                    if self.stream.is_none() {
                        if let Some(mut encoder) = self.shared_encoder.take() {
                            encoder.finish();
                            segment.stop(&encoder);
                        }
                    } else if let Some(encoder) = self.shared_encoder.as_ref() {
                        segment.stop(encoder);
                    }
                    self.emit(EngineEvent::RecordingSaved(path.clone()));
                    Ok(Some(path))
                } else {
                    if self.stream.is_none() {
                        self.stop_shared_encoder();
                    }
                    Ok(None)
                }
            }
        };
        self.clear_output_converters_if_idle();
        result
    }

    pub fn pause_recording(&mut self) -> Result<(), String> {
        let Some(rec_spec) = self.recording.as_ref().and_then(|rec| match &rec.mode {
            RecordingMode::Own(handle) => Some(handle.conversion),
            RecordingMode::Shared(_) => self
                .shared_encoder
                .as_ref()
                .map(|encoder| encoder.spec().conversion()),
        }) else {
            return Err("Not recording".to_string());
        };
        self.flush_output_converters(&[rec_spec]);
        let Some(rec) = self.recording.as_mut() else {
            return Err("Not recording".to_string());
        };
        if let RecordingMode::Own(handle) = &mut rec.mode {
            handle.pause();
            return Ok(());
        }
        let taken = {
            let RecordingMode::Shared(state) = &mut rec.mode else {
                unreachable!();
            };
            if let Some(segment) = state.segment.take() {
                state.frozen_elapsed = self.clock.now().saturating_duration_since(state.started_at);
                let path = segment.path.clone();
                Some((segment, path))
            } else {
                None
            }
        };
        if let Some((segment, path)) = taken {
            rec.kind = OutputKind::Recording { path: path.clone() };
            if let Some(id) = self.recording_sink_id.take() {
                self.audio.remove_output_sink(id);
            }
            if let Some(encoder) = self.shared_encoder.as_ref() {
                segment.stop(encoder);
            }
            self.emit(EngineEvent::RecordingSaved(path));
        }
        Ok(())
    }

    pub fn resume_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(rec) = self.recording.as_mut() else {
            return Err("Not recording".to_string());
        };
        match &mut rec.mode {
            RecordingMode::Own(handle) => {
                handle.resume();
                return Ok(None);
            }
            RecordingMode::Shared(state) => {
                if state.segment.is_some() {
                    return Ok(None);
                }
            }
        }
        let (rec_cfg, track_channels) = {
            let rec = self.recording.as_ref().unwrap();
            let RecordingMode::Shared(state) = &rec.mode else {
                unreachable!();
            };
            (state.rec.clone(), state.track_channels.clone())
        };
        let sink_id = self.next_sink_id;
        self.next_sink_id += 1;
        let sink = {
            let encoder = self
                .shared_encoder
                .as_ref()
                .ok_or_else(|| "Shared encoder unavailable".to_string())?;
            output::start_shared_recording_sink(&rec_cfg, track_channels.clone(), encoder, sink_id)?
        };
        let path = sink.path.clone();
        let Some(mixed) = sink.audio_txs.first().cloned() else {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.stop(encoder);
            }
            return Err("Recording audio pipeline missing".to_string());
        };
        let track_senders = Self::recording_track_senders(&track_channels, &sink.audio_txs);
        self.audio.add_output_sink(sink_id, mixed, track_senders);
        self.recording_sink_id = Some(sink_id);
        let rec = self.recording.as_mut().unwrap();
        rec.kind = OutputKind::Recording { path: path.clone() };
        let RecordingMode::Shared(state) = &mut rec.mode else {
            unreachable!();
        };
        state.segment = Some(sink);
        state.started_at = self.clock.now();
        state.frozen_elapsed = Duration::ZERO;
        Ok(Some(path))
    }
}
