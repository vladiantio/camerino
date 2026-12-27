use std::collections::VecDeque;
use std::time::{Duration, Instant};

const FPS_WINDOW: Duration = Duration::from_secs(1);

/// Rolling one-second window of frames rendered and delivered to active outputs.
#[derive(Default)]
pub struct OutputFps {
    frames: VecDeque<Instant>,
    started_at: Option<Instant>,
    last_frame_at: Option<Instant>,
}

impl OutputFps {
    pub fn record(&mut self, now: Instant) {
        let has_recent = self
            .last_frame_at
            .is_some_and(|last| now.saturating_duration_since(last) <= FPS_WINDOW);
        if !has_recent {
            self.frames.clear();
            self.started_at = Some(now);
        }
        self.frames.push_back(now);
        self.last_frame_at = Some(now);
        self.prune(now);
    }

    fn prune(&mut self, now: Instant) {
        while let Some(front) = self.frames.front().copied() {
            if now.saturating_duration_since(front) >= FPS_WINDOW {
                self.frames.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn measured(&self, now: Instant) -> f64 {
        let count = self.prune_count(now);
        if count == 0 {
            return 0.0;
        }
        if let Some(started_at) = self.started_at {
            let elapsed = now.saturating_duration_since(started_at);
            if elapsed < FPS_WINDOW {
                if count <= 1 || elapsed.is_zero() {
                    return 0.0;
                }
                // While the first window is still filling, measure against the
                // elapsed span instead of reporting a fraction of the real FPS.
                return (count - 1) as f64 / elapsed.as_secs_f64();
            }
        }
        count as f64 / FPS_WINDOW.as_secs_f64()
    }

    fn prune_count(&self, now: Instant) -> usize {
        self.frames
            .iter()
            .filter(|&&t| now.saturating_duration_since(t) < FPS_WINDOW)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_fps_counts_frames_in_rolling_window() {
        let t0 = Instant::now();
        let mut fps = OutputFps::default();
        for i in 0..=60 {
            fps.record(t0 + Duration::from_millis(i * 1000 / 60));
        }
        let measured = fps.measured(t0 + Duration::from_secs(1));
        assert!((measured - 60.0).abs() < 0.001, "measured {measured}");
        assert_eq!(fps.measured(t0 + Duration::from_secs(3)), 0.0);
    }

    #[test]
    fn output_fps_measures_first_window_against_elapsed() {
        let t0 = Instant::now();
        let mut fps = OutputFps::default();
        for i in 0..=30 {
            fps.record(t0 + Duration::from_millis(i * 1000 / 60));
        }
        let measured = fps.measured(t0 + Duration::from_millis(500));
        assert!((measured - 60.0).abs() < 0.001, "measured {measured}");
    }
}
