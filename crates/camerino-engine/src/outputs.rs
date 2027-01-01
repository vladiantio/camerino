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

    pub(crate) fn register_audio_sink(
        &mut self,
        audio_txs: &[Sender<Vec<f32>>],
        mixed_feed_id: u64,
        tracks: &[(String, String)],
        missing_message: &str,
    ) -> Result<u64, String> {
        let Some(mixed) = audio_txs.first().cloned() else {
            return Err(missing_message.to_string());
        };
        let track_senders = Self::recording_track_senders(tracks, audio_txs);
        let sink_id = self.next_sink_id;
        self.next_sink_id += 1;
        self.audio
            .add_output_sink(sink_id, mixed, mixed_feed_id, track_senders);
        Ok(sink_id)
    }

    pub(crate) fn shared_output_active(&self) -> bool {
        self.stream.is_some()
            || matches!(
                &self.recording,
                Some(RecordingHandle {
                    mode: RecordingMode::Shared(state),
                    ..
                }) if !state.paused
            )
    }

    pub(crate) fn dispatch_output_frame(
        &mut self,
        spec: &YuvConversionSpec,
        frame: &Arc<VideoFrame>,
    ) -> bool {
        self.output.send_video(spec, frame.clone())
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
            }) => !state.paused && !self.profile.recording.split_on_stream_bitrate_change,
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
            }) if !state.paused => Some((state.rec.clone(), state.track_channels.clone())),
            _ => None,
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
        let start =
            self.output
                .start_recording(&self.profile, tracks.clone(), self.clock.clone())?;
        let sink_id = match self.register_audio_sink(
            &start.audio_txs,
            start.mixed_feed_id,
            &tracks,
            "Recording audio pipeline missing",
        ) {
            Ok(id) => id,
            Err(e) => {
                let _ = self.output.stop_recording();
                return Err(e);
            }
        };
        self.recording_sink_id = Some(sink_id);
        let now = self.clock.now();
        let mode = if start.uses_stream_encoder {
            RecordingMode::Shared(SharedRecordingState {
                rec: self.profile.recording.clone(),
                track_channels: tracks,
                started_at: now,
                frozen_elapsed: Duration::ZERO,
                paused: false,
            })
        } else {
            RecordingMode::Own(OwnRecordingState::new(now))
        };
        let path = match &start.kind {
            OutputKind::Recording { path } => path.clone(),
        };
        self.recording = Some(RecordingHandle {
            kind: start.kind,
            mode,
            conversion: start.conversion,
            clock: self.clock.clone(),
        });
        self.update_source_activity();
        Ok(path)
    }

    pub(crate) fn poll_recording_error(&mut self) {
        let Some(error) = self.output.recording_error() else {
            return;
        };
        if let Some(id) = self.recording_sink_id.take() {
            self.audio.remove_output_sink(id);
        }
        let _ = self.output.stop_recording();
        self.recording = None;
        self.clear_output_converters_if_idle();
        self.update_source_activity();
        self.emit(EngineEvent::Error(format!("Recording failed: {error}")));
    }

    pub fn stop_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(rec) = self.recording.as_ref() else {
            return Err("Not recording".to_string());
        };
        let rec_spec = rec.conversion();
        self.flush_output_converters(&[rec_spec]);
        self.recording = None;
        if let Some(id) = self.recording_sink_id.take() {
            self.audio.remove_output_sink(id);
        }
        let result = self.output.stop_recording();
        self.clear_output_converters_if_idle();
        self.update_source_activity();
        match result {
            Ok(Some(path)) => {
                self.emit(EngineEvent::RecordingSaved(path.clone()));
                Ok(Some(path))
            }
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn pause_recording(&mut self) -> Result<(), String> {
        let Some(rec) = self.recording.as_ref() else {
            return Err("Not recording".to_string());
        };
        let rec_spec = rec.conversion();
        self.flush_output_converters(&[rec_spec]);
        let now = self.clock.now();
        let paused_shared_path = self.output.pause_recording()?;
        if let Some(path) = paused_shared_path {
            if let Some(id) = self.recording_sink_id.take() {
                self.audio.remove_output_sink(id);
            }
            if let Some(rec) = self.recording.as_mut() {
                rec.kind = OutputKind::Recording { path: path.clone() };
                if let RecordingMode::Shared(state) = &mut rec.mode {
                    state.paused = true;
                    state.frozen_elapsed = now.saturating_duration_since(state.started_at);
                }
            }
            self.emit(EngineEvent::RecordingSaved(path));
            return Ok(());
        }
        if let Some(rec) = self.recording.as_mut() {
            if let RecordingMode::Own(state) = &mut rec.mode {
                state.pause(now);
            }
        }
        Ok(())
    }

    pub fn resume_recording(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(rec) = self.recording.as_ref() else {
            return Err("Not recording".to_string());
        };
        let is_shared = !rec.is_own();
        let tracks = rec.shared_tracks().unwrap_or_default();
        let now = self.clock.now();
        let restarted =
            self.output
                .resume_recording(&self.profile, tracks.clone(), self.clock.clone())?;
        if !is_shared {
            if let Some(rec) = self.recording.as_mut() {
                if let RecordingMode::Own(state) = &mut rec.mode {
                    state.resume(now);
                }
            }
            return Ok(None);
        }
        let Some(start) = restarted else {
            return Ok(None);
        };
        let sink_id = match self.register_audio_sink(
            &start.audio_txs,
            start.mixed_feed_id,
            &tracks,
            "Recording audio pipeline missing",
        ) {
            Ok(id) => id,
            Err(e) => {
                let _ = self.output.stop_recording();
                return Err(e);
            }
        };
        self.recording_sink_id = Some(sink_id);
        let path = match &start.kind {
            OutputKind::Recording { path } => path.clone(),
        };
        if let Some(rec) = self.recording.as_mut() {
            rec.kind = start.kind;
            rec.conversion = start.conversion;
            if let RecordingMode::Shared(state) = &mut rec.mode {
                state.paused = false;
                state.started_at = now;
                state.frozen_elapsed = Duration::ZERO;
            }
        }
        Ok(Some(path))
    }
}
