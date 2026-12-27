use super::*;

impl Engine {
    pub fn start_stream(&mut self, stream_key: &str) -> Result<(), String> {
        if self.stream.is_some() {
            return Err("Already streaming".to_string());
        }
        let created_encoder = self.shared_encoder.is_none();
        if created_encoder {
            output::validate_stream_url(&self.profile)?;
            let spec = output::VideoSpec::for_stream(&self.profile);
            let encoder = SharedVideoEncoder::new(spec)?;
            self.shared_encoder = Some(encoder);
        }
        let sink_id = self.next_sink_id;
        self.next_sink_id += 1;
        let handle = {
            let encoder = self.shared_encoder.as_ref().unwrap();
            match output::spawn_stream_sink(&self.profile, stream_key, encoder, sink_id) {
                Ok(handle) => handle,
                Err(e) => {
                    if created_encoder {
                        self.stop_shared_encoder();
                    }
                    return Err(e);
                }
            }
        };
        let Some(mixed) = handle.audio_txs.first().cloned() else {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                handle.abort(encoder);
            }
            if created_encoder {
                self.stop_shared_encoder();
            }
            return Err("Stream audio pipeline missing".to_string());
        };
        let ladder = output::bitrate_ladder_kbps(
            self.shared_encoder
                .as_ref()
                .map(|encoder| encoder.spec().bitrate_kbps)
                .unwrap_or(self.profile.stream.bitrate_kbps),
        );
        self.audio.add_output_sink(sink_id, mixed, Vec::new());
        self.stream = Some(StreamHandle {
            key: stream_key.trim().to_string(),
            clock: self.clock.clone(),
            started_at: self.clock.now(),
            phase: StreamPhase::Live,
            sink: Some(handle),
            sink_id: Some(sink_id),
            stall_timeout: output::stream_stall_timeout(&self.profile),
            ladder,
            rung: 0,
            audio_bitrate_kbps: self.profile.stream.audio_bitrate_kbps,
            pressure_since: None,
            stable_since: None,
            adjust_retry_at: None,
        });
        Ok(())
    }

    pub fn stop_stream(&mut self) -> Result<(), String> {
        if self.stream.is_none() {
            return Err("Not streaming".to_string());
        }
        if let Some(spec) = self
            .shared_encoder
            .as_ref()
            .map(|encoder| encoder.spec().conversion())
        {
            self.flush_output_converters(&[spec]);
        }
        let Some(handle) = self.stream.take() else {
            return Err("Not streaming".to_string());
        };
        if let Some(id) = handle.sink_id {
            self.audio.remove_output_sink(id);
        }
        let stall_timeout = handle.stall_timeout;
        let mut sink = handle.sink;
        let healthy = sink
            .as_mut()
            .map(|s| s.check_health(self.clock.now(), stall_timeout).is_ok())
            .unwrap_or(true);
        if self.recording_uses_shared_output() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                if let Some(sink) = sink {
                    if healthy {
                        sink.stop(encoder);
                    } else {
                        sink.abort(encoder);
                    }
                }
            }
        } else if let Some(mut encoder) = self.shared_encoder.take() {
            encoder.finish();
            if let Some(sink) = sink {
                if healthy {
                    sink.stop(&encoder);
                } else {
                    sink.abort(&encoder);
                }
            }
        }
        self.clear_output_converters_if_idle();
        Ok(())
    }

    pub(crate) fn release_stream_sink(&mut self) {
        let Some(handle) = self.stream.as_mut() else {
            return;
        };
        if let Some(id) = handle.sink_id.take() {
            self.audio.remove_output_sink(id);
        }
        if let Some(sink) = handle.sink.take() {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.abort(encoder);
            }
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
        let new_spec = {
            let encoder = self
                .shared_encoder
                .as_ref()
                .ok_or_else(|| "Shared encoder unavailable".to_string())?;
            let mut spec = encoder.spec().clone();
            spec.bitrate_kbps = new_bitrate;
            spec
        };
        let new_encoder = SharedVideoEncoder::new(new_spec)?;
        let split_rec = if self.profile.recording.split_on_stream_bitrate_change {
            self.active_shared_recording_params()
        } else {
            None
        };
        let old_encoder = self
            .shared_encoder
            .take()
            .ok_or_else(|| "Shared encoder unavailable".to_string())?;
        if split_rec.is_some() {
            if let Some(path) = self.close_shared_recording_segment(&old_encoder) {
                self.emit(EngineEvent::RecordingSaved(path));
            }
        }
        let old_sink = self.stream.as_mut().and_then(|handle| handle.sink.take());
        let old_sink_id = self
            .stream
            .as_mut()
            .and_then(|handle| handle.sink_id.take());
        if let Some(id) = old_sink_id {
            self.audio.remove_output_sink(id);
        }
        if let Some(sink) = old_sink {
            sink.abort(&old_encoder);
        }
        old_encoder.stop();
        self.shared_encoder = Some(new_encoder);
        if let Some((rec_cfg, track_channels)) = split_rec {
            let result = {
                let encoder = self.shared_encoder.as_ref().unwrap();
                Self::open_shared_recording_segment(
                    &mut self.next_sink_id,
                    &self.audio,
                    &mut self.recording_sink_id,
                    &rec_cfg,
                    &track_channels,
                    encoder,
                )
            };
            match result {
                Ok(sink) => {
                    let path = sink.path.clone();
                    if let Some(rec) = self.recording.as_mut() {
                        if let RecordingMode::Shared(state) = &mut rec.mode {
                            state.segment = Some(sink);
                            state.started_at = self.clock.now();
                            state.frozen_elapsed = Duration::ZERO;
                            rec.kind = OutputKind::Recording { path };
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
        if let Some(handle) = self.stream.as_mut() {
            handle.rung = new_rung;
            handle.pressure_since = None;
            handle.stable_since = None;
            handle.adjust_retry_at = None;
        }
        eprintln!("camerino: adaptive bitrate: {old_bitrate} -> {new_bitrate} kbps ({reason})");
        if spawn_sink {
            let sink_id = self.next_sink_id;
            self.next_sink_id += 1;
            let encoder = self.shared_encoder.as_ref().unwrap();
            let sink = output::spawn_stream_sink(&self.profile, &key, encoder, sink_id)?;
            let Some(mixed) = sink.audio_txs.first().cloned() else {
                if let Some(encoder) = self.shared_encoder.as_ref() {
                    sink.abort(encoder);
                }
                return Err("Stream audio pipeline missing".to_string());
            };
            self.audio.add_output_sink(sink_id, mixed, Vec::new());
            if let Some(handle) = self.stream.as_mut() {
                handle.sink = Some(sink);
                handle.sink_id = Some(sink_id);
                handle.audio_bitrate_kbps = self.profile.stream.audio_bitrate_kbps;
            }
        }
        Ok(())
    }

    pub(crate) fn apply_live_adaptive_change(
        &mut self,
        now: Instant,
        to_rung: usize,
        reason: &str,
    ) {
        if let Err(e) = self.change_stream_bitrate(to_rung, reason, true) {
            eprintln!("camerino: adaptive bitrate change failed: {e}");
            let sink_missing = self
                .stream
                .as_ref()
                .is_some_and(|handle| handle.sink.is_none());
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
            eprintln!("camerino: adaptive bitrate downshift failed: {e}");
        }
    }

    pub(crate) fn stream_reconnect_failed(&mut self, now: Instant, reason: &str) {
        let mut delay = reconnect_delay(0);
        if let Some(handle) = self.stream.as_mut() {
            if let StreamPhase::Reconnecting {
                attempt,
                next_attempt_at,
            } = &mut handle.phase
            {
                *attempt = attempt.saturating_add(1);
                delay = reconnect_delay(*attempt);
                *next_attempt_at = Some(now + delay);
            }
        }
        self.adaptive_downshift_for_retry(reason);
        eprintln!(
            "camerino: stream reconnect attempt failed: {reason}; retrying in {}s",
            delay.as_secs()
        );
    }

    pub(crate) fn attempt_stream_reconnect(&mut self, now: Instant) {
        let Some(key) = self.stream.as_ref().map(|h| h.key.clone()) else {
            return;
        };
        let sink_id = self.next_sink_id;
        let spawned = match self.shared_encoder.as_ref() {
            Some(encoder) => output::spawn_stream_sink(&self.profile, &key, encoder, sink_id),
            None => Err("shared encoder unavailable".to_string()),
        };
        let sink = match spawned {
            Ok(sink) => sink,
            Err(e) => {
                self.stream_reconnect_failed(now, &e);
                return;
            }
        };
        let Some(mixed) = sink.audio_txs.first().cloned() else {
            if let Some(encoder) = self.shared_encoder.as_ref() {
                sink.abort(encoder);
            }
            self.stream_reconnect_failed(now, "stream audio pipeline missing");
            return;
        };
        self.next_sink_id += 1;
        self.audio.add_output_sink(sink_id, mixed, Vec::new());
        if let Some(handle) = self.stream.as_mut() {
            handle.sink = Some(sink);
            handle.sink_id = Some(sink_id);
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
                StreamPhase::Live => match handle.sink.as_mut() {
                    Some(sink) => {
                        let timeout = handle.stall_timeout;
                        let health = sink.check_health(now, timeout);
                        let dropped = sink.take_dropped_chunks();
                        let pressure = sink.under_pressure(now);
                        let started = sink.has_started();
                        match health {
                            Err(reason) => StreamStep::Lost {
                                reason,
                                was_live: true,
                            },
                            Ok(()) => match handle.update_adaptive(
                                now,
                                adaptive_enabled,
                                adaptive_suspended,
                                started,
                                dropped,
                                pressure,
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
                    None => StreamStep::Lost {
                        reason: "stream sink missing".to_string(),
                        was_live: true,
                    },
                },
                StreamPhase::Reconnecting {
                    next_attempt_at, ..
                } => {
                    if let Some(sink) = handle.sink.as_mut() {
                        match sink.check_health(now, handle.stall_timeout) {
                            Err(reason) => StreamStep::Lost {
                                reason,
                                was_live: false,
                            },
                            Ok(()) if sink.has_started() => StreamStep::Reconnected,
                            Ok(()) => StreamStep::None,
                        }
                    } else if next_attempt_at.is_some_and(|t| now >= t) {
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
                    handle.phase = StreamPhase::Live;
                }
                self.emit(EngineEvent::StreamReconnected);
            }
            StreamStep::Lost { reason, was_live } => {
                eprintln!("camerino: stream connection lost: {reason}");
                self.release_stream_sink();
                let mut failed_retry_in = None;
                if let Some(handle) = self.stream.as_mut() {
                    if was_live {
                        handle.phase = StreamPhase::Reconnecting {
                            attempt: 0,
                            next_attempt_at: Some(now + reconnect_delay(0)),
                        };
                    } else if let StreamPhase::Reconnecting {
                        attempt,
                        next_attempt_at,
                    } = &mut handle.phase
                    {
                        *attempt = attempt.saturating_add(1);
                        let delay = reconnect_delay(*attempt);
                        *next_attempt_at = Some(now + delay);
                        failed_retry_in = Some(delay);
                    }
                }
                self.adaptive_downshift_for_retry(&reason);
                if let Some(delay) = failed_retry_in {
                    eprintln!(
                        "camerino: stream reconnect attempt failed: {reason}; retrying in {}s",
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
