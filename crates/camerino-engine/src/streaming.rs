use super::*;

impl Engine {
    pub fn start_stream(&mut self, stream_key: &str) -> Result<(), String> {
        if self.stream.is_some() {
            return Err("Already streaming".to_string());
        }
        let start = self
            .output
            .start_stream(&self.profile, stream_key, self.clock.clone())?;
        let sink_id = match self.register_audio_sink(
            &start.audio_txs,
            start.mixed_feed_id,
            &[],
            "Stream audio pipeline missing",
        ) {
            Ok(id) => id,
            Err(e) => {
                let _ = self.output.stop_stream(&self.profile, false, false);
                return Err(e);
            }
        };
        let ladder = self.output.bitrate_ladder_kbps(&self.profile);
        self.stream = Some(StreamHandle {
            key: stream_key.trim().to_string(),
            clock: self.clock.clone(),
            started_at: self.clock.now(),
            phase: StreamPhase::Live,
            sink_present: true,
            audio_sink_id: Some(sink_id),
            stall_timeout: start.stall_timeout,
            ladder,
            rung: 0,
            audio_bitrate_kbps: start.audio_bitrate_kbps,
            pressure_since: None,
            stable_since: None,
            adjust_retry_at: None,
            conversion: start.conversion,
        });
        self.update_source_activity();
        Ok(())
    }

    pub fn stop_stream(&mut self) -> Result<(), String> {
        let Some(handle) = self.stream.as_ref() else {
            return Err("Not streaming".to_string());
        };
        let spec = handle.conversion;
        let stall_timeout = handle.stall_timeout;
        self.flush_output_converters(&[spec]);
        let handle = self.stream.take().unwrap();
        if let Some(id) = handle.audio_sink_id {
            self.audio.remove_output_sink(id);
        }
        let healthy = if handle.sink_present {
            self.output
                .stream_signals(self.clock.now(), stall_timeout)
                .is_ok()
        } else {
            true
        };
        let keep_encoder = self.recording_uses_shared_output();
        let result = self
            .output
            .stop_stream(&self.profile, keep_encoder, healthy);
        self.clear_output_converters_if_idle();
        self.update_source_activity();
        result
    }

    pub(crate) fn release_stream_sink(&mut self) {
        let Some(handle) = self.stream.as_mut() else {
            return;
        };
        if let Some(id) = handle.audio_sink_id.take() {
            self.audio.remove_output_sink(id);
        }
        if handle.sink_present {
            handle.sink_present = false;
            self.output.abort_stream_sink();
        }
    }

    pub(crate) fn change_stream_bitrate(
        &mut self,
        new_rung: usize,
        reason: &str,
        spawn_sink: bool,
    ) -> Result<(), String> {
        let (old_bitrate, new_bitrate, key) = {
            let handle = self
                .stream
                .as_ref()
                .ok_or_else(|| "Not streaming".to_string())?;
            if new_rung >= handle.ladder.len() {
                return Err(format!("Invalid adaptive bitrate rung {new_rung}"));
            }
            if new_rung == handle.rung {
                return Ok(());
            }
            (
                handle.ladder[handle.rung],
                handle.ladder[new_rung],
                handle.key.clone(),
            )
        };
        let split_rec = if self.profile.recording.split_on_stream_bitrate_change {
            self.active_shared_recording_params()
        } else {
            None
        };
        if split_rec.is_some() {
            if let Ok(Some(path)) = self.output.detach_shared_recording() {
                if let Some(id) = self.recording_sink_id.take() {
                    self.audio.remove_output_sink(id);
                }
                if let Some(rec) = self.recording.as_mut() {
                    rec.kind = OutputKind::Recording { path: path.clone() };
                }
                self.emit(EngineEvent::RecordingSaved(path));
            }
        }
        let old_sink_id = self.stream.as_mut().and_then(|h| h.audio_sink_id.take());
        if let Some(id) = old_sink_id {
            self.audio.remove_output_sink(id);
        }
        let changed =
            self.output
                .change_stream_bitrate(&self.profile, &key, new_bitrate, spawn_sink);
        let stream_audio = match changed {
            Ok(audio) => audio,
            Err(e) => {
                if let Some(handle) = self.stream.as_mut() {
                    handle.sink_present = false;
                }
                return Err(e);
            }
        };
        if let Some(handle) = self.stream.as_mut() {
            handle.rung = new_rung;
            handle.pressure_since = None;
            handle.stable_since = None;
            handle.adjust_retry_at = None;
            handle.sink_present = false;
        }
        if let Some(audio) = stream_audio {
            let sink_id = self.register_audio_sink(
                &audio.audio_txs,
                audio.mixed_feed_id,
                &[],
                "Stream audio pipeline missing",
            )?;
            if let Some(handle) = self.stream.as_mut() {
                handle.audio_sink_id = Some(sink_id);
                handle.sink_present = true;
                handle.audio_bitrate_kbps = self.profile.stream.audio_bitrate_kbps;
            }
        }
        if let Some((rec_cfg, track_channels)) = split_rec {
            let result = self.output.attach_shared_recording(
                &self.profile,
                &rec_cfg,
                track_channels.clone(),
                self.clock.clone(),
            );
            match result {
                Ok(start) => {
                    let sink_id = self.register_audio_sink(
                        &start.audio_txs,
                        start.mixed_feed_id,
                        &track_channels,
                        "Recording audio pipeline missing",
                    );
                    match sink_id {
                        Ok(sink_id) => {
                            self.recording_sink_id = Some(sink_id);
                            let path = match &start.kind {
                                OutputKind::Recording { path } => path.clone(),
                            };
                            if let Some(rec) = self.recording.as_mut() {
                                rec.kind = start.kind;
                                rec.conversion = start.conversion;
                                if let RecordingMode::Shared(state) = &mut rec.mode {
                                    state.started_at = self.clock.now();
                                    state.frozen_elapsed = Duration::ZERO;
                                    state.paused = false;
                                }
                            }
                            let _ = path;
                        }
                        Err(e) => {
                            let _ = self.output.stop_recording();
                            self.emit(EngineEvent::Error(format!(
                                "Recording failed after adaptive bitrate change: {e}"
                            )));
                        }
                    }
                }
                Err(e) => {
                    self.emit(EngineEvent::Error(format!(
                        "Recording failed after adaptive bitrate change: {e}"
                    )));
                }
            }
        }
        log::info!("adaptive bitrate: {old_bitrate} -> {new_bitrate} kbps ({reason})");
        Ok(())
    }

    pub(crate) fn apply_live_adaptive_change(
        &mut self,
        now: Instant,
        to_rung: usize,
        reason: &str,
    ) {
        if let Err(e) = self.change_stream_bitrate(to_rung, reason, true) {
            log::warn!("adaptive bitrate change failed: {e}");
            let sink_missing = self
                .stream
                .as_ref()
                .is_some_and(|handle| !handle.sink_present);
            if sink_missing {
                self.release_stream_sink();
                if let Some(handle) = self.stream.as_mut() {
                    handle.phase = StreamPhase::Reconnecting {
                        attempt: 0,
                        next_attempt_at: Some(now + reconnect_delay(0)),
                    };
                }
                self.emit(EngineEvent::StreamReconnecting);
            } else if let Some(handle) = self.stream.as_mut() {
                handle.adjust_retry_at = Some(now + ADAPTIVE_RETRY_DELAY);
            }
        }
    }

    pub(crate) fn adaptive_downshift_for_retry(&mut self, reason: &str) {
        if !self.profile.stream.adaptive_bitrate || self.recording_suspends_adaptation() {
            return;
        }
        let Some(handle) = self.stream.as_ref() else {
            return;
        };
        if handle.rung + 1 >= handle.ladder.len() {
            return;
        }
        let to_rung = handle.rung + 1;
        if let Err(e) = self.change_stream_bitrate(to_rung, &format!("reconnect: {reason}"), false)
        {
            log::warn!("adaptive bitrate downshift failed: {e}");
        }
    }

    pub(crate) fn stream_reconnect_failed(&mut self, now: Instant, reason: &str) {
        let delay = self
            .stream
            .as_mut()
            .map(|handle| handle.note_reconnect_failed(now))
            .unwrap_or_else(|| reconnect_delay(0));
        self.adaptive_downshift_for_retry(reason);
        log::warn!(
            "stream reconnect attempt failed: {reason}; retrying in {}s",
            delay.as_secs()
        );
    }

    pub(crate) fn attempt_stream_reconnect(&mut self, now: Instant) {
        let Some(key) = self.stream.as_ref().map(|h| h.key.clone()) else {
            return;
        };
        let audio = match self.output.reconnect_stream(&self.profile, &key) {
            Ok(audio) => audio,
            Err(e) => {
                self.stream_reconnect_failed(now, &e);
                return;
            }
        };
        let sink_id = match self.register_audio_sink(
            &audio.audio_txs,
            audio.mixed_feed_id,
            &[],
            "stream audio pipeline missing",
        ) {
            Ok(id) => id,
            Err(e) => {
                self.output.abort_stream_sink();
                self.stream_reconnect_failed(now, &e);
                return;
            }
        };
        if let Some(handle) = self.stream.as_mut() {
            handle.audio_sink_id = Some(sink_id);
            handle.sink_present = true;
            handle.audio_bitrate_kbps = self.profile.stream.audio_bitrate_kbps;
            if let StreamPhase::Reconnecting {
                next_attempt_at, ..
            } = &mut handle.phase
            {
                *next_attempt_at = None;
            }
        }
    }

    pub(crate) fn poll_stream(&mut self, now: Instant) {
        enum StreamStep {
            None,
            Attempt,
            Reconnected,
            Adapt {
                to_rung: usize,
                reason: &'static str,
            },
            Lost {
                reason: String,
                was_live: bool,
            },
        }
        let adaptive_enabled = self.profile.stream.adaptive_bitrate;
        let adaptive_suspended = self.recording_suspends_adaptation();
        let step = {
            let Some(handle) = self.stream.as_mut() else {
                return;
            };
            match &mut handle.phase {
                StreamPhase::Live => {
                    if !handle.sink_present {
                        StreamStep::Lost {
                            reason: "stream sink missing".to_string(),
                            was_live: true,
                        }
                    } else {
                        let timeout = handle.stall_timeout;
                        match self.output.stream_signals(now, timeout) {
                            Err(reason) => StreamStep::Lost {
                                reason,
                                was_live: true,
                            },
                            Ok(signals) => match handle.update_adaptive(
                                now,
                                adaptive_enabled,
                                adaptive_suspended,
                                signals.started,
                                signals.dropped,
                                signals.pressure,
                            ) {
                                AdaptiveDecision::None => StreamStep::None,
                                AdaptiveDecision::Down { immediate } => {
                                    let to_rung = handle.rung + 1;
                                    if to_rung < handle.ladder.len() {
                                        StreamStep::Adapt {
                                            to_rung,
                                            reason: if immediate {
                                                "sink queue full"
                                            } else {
                                                "upload backpressure"
                                            },
                                        }
                                    } else {
                                        StreamStep::None
                                    }
                                }
                                AdaptiveDecision::Up => {
                                    if handle.rung > 0 {
                                        StreamStep::Adapt {
                                            to_rung: handle.rung - 1,
                                            reason: "upload stable",
                                        }
                                    } else {
                                        StreamStep::None
                                    }
                                }
                            },
                        }
                    }
                }
                StreamPhase::Reconnecting { .. } => {
                    if handle.sink_present {
                        match self.output.stream_signals(now, handle.stall_timeout) {
                            Err(reason) => StreamStep::Lost {
                                reason,
                                was_live: false,
                            },
                            Ok(signals) if signals.started => StreamStep::Reconnected,
                            Ok(_) => StreamStep::None,
                        }
                    } else if handle.reconnect_due(now) {
                        StreamStep::Attempt
                    } else {
                        StreamStep::None
                    }
                }
            }
        };
        match step {
            StreamStep::None => {}
            StreamStep::Attempt => self.attempt_stream_reconnect(now),
            StreamStep::Adapt { to_rung, reason } => {
                self.apply_live_adaptive_change(now, to_rung, reason);
            }
            StreamStep::Reconnected => {
                if let Some(handle) = self.stream.as_mut() {
                    handle.note_reconnected();
                }
                self.emit(EngineEvent::StreamReconnected);
            }
            StreamStep::Lost { reason, was_live } => {
                log::warn!("stream connection lost: {reason}");
                self.release_stream_sink();
                let failed_retry_in = self
                    .stream
                    .as_mut()
                    .and_then(|handle| handle.note_lost(now, was_live));
                self.adaptive_downshift_for_retry(&reason);
                if let Some(delay) = failed_retry_in {
                    log::warn!(
                        "stream reconnect attempt failed: {reason}; retrying in {}s",
                        delay.as_secs()
                    );
                }
                if was_live {
                    self.emit(EngineEvent::StreamReconnecting);
                }
            }
        }
    }
}
