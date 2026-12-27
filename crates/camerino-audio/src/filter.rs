use camerino_model::config::FilterConfig;
use std::ffi::c_void;
use std::ptr;

pub const SAMPLE_RATE: u32 = 48_000;
pub const BLOCK_FRAMES: usize = 480;
pub const BLOCK_SAMPLES: usize = BLOCK_FRAMES * 2;

#[repr(C)]
struct DenoiseState {
    _private: [u8; 0],
}

extern "C" {
    fn rnnoise_create(model: *mut c_void) -> *mut DenoiseState;
    fn rnnoise_destroy(state: *mut DenoiseState);
    fn rnnoise_process_frame(state: *mut DenoiseState, out: *mut f32, input: *const f32) -> f32;
}

struct RnnoisePair {
    left: *mut DenoiseState,
    right: *mut DenoiseState,
}

impl RnnoisePair {
    fn new() -> Self {
        unsafe {
            Self {
                left: rnnoise_create(ptr::null_mut()),
                right: rnnoise_create(ptr::null_mut()),
            }
        }
    }

    fn process(&mut self, block: &mut [f32; BLOCK_SAMPLES]) {
        if self.left.is_null() || self.right.is_null() {
            return;
        }
        let mut input = [0.0f32; BLOCK_FRAMES];
        let mut output = [0.0f32; BLOCK_FRAMES];
        for (ch, state) in [self.left, self.right].into_iter().enumerate() {
            for i in 0..BLOCK_FRAMES {
                input[i] = block[i * 2 + ch] * 32768.0;
            }
            unsafe {
                rnnoise_process_frame(state, output.as_mut_ptr(), input.as_ptr());
            }
            for i in 0..BLOCK_FRAMES {
                let v = output[i] / 32768.0;
                block[i * 2 + ch] = if v.is_finite() {
                    v.clamp(-4.0, 4.0)
                } else {
                    0.0
                };
            }
        }
    }
}

impl Drop for RnnoisePair {
    fn drop(&mut self) {
        unsafe {
            if !self.left.is_null() {
                rnnoise_destroy(self.left);
            }
            if !self.right.is_null() {
                rnnoise_destroy(self.right);
            }
        }
    }
}

#[derive(Default)]
struct GateState {
    gain: f32,
}

impl GateState {
    fn new() -> Self {
        Self { gain: 0.0 }
    }

    fn process(
        &mut self,
        block: &mut [f32; BLOCK_SAMPLES],
        threshold_db: f32,
        attack_ms: f32,
        release_ms: f32,
    ) {
        let threshold = 10f32.powf(threshold_db / 20.0);
        let attack = coef(attack_ms);
        let release = coef(release_ms);
        for i in 0..BLOCK_FRAMES {
            let l = block[i * 2];
            let r = block[i * 2 + 1];
            let peak = l.abs().max(r.abs());
            let target = if peak >= threshold { 1.0 } else { 0.0 };
            let c = if target > self.gain { attack } else { release };
            self.gain = target + (self.gain - target) * c;
            block[i * 2] *= self.gain;
            block[i * 2 + 1] *= self.gain;
        }
    }
}

#[derive(Default)]
struct CompressorState {
    env_db: f32,
    initialized: bool,
}

impl CompressorState {
    fn new() -> Self {
        Self {
            env_db: -120.0,
            initialized: true,
        }
    }

    fn process(
        &mut self,
        block: &mut [f32; BLOCK_SAMPLES],
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
    ) {
        let ratio = ratio.max(1.0);
        let attack = coef(attack_ms);
        let release = coef(release_ms);
        let makeup = 10f32.powf(makeup_db / 20.0);
        if !self.initialized {
            self.env_db = -120.0;
            self.initialized = true;
        }
        for i in 0..BLOCK_FRAMES {
            let l = block[i * 2];
            let r = block[i * 2 + 1];
            let peak = l.abs().max(r.abs()).max(1e-6);
            let level_db = 20.0 * peak.log10();
            let c = if level_db > self.env_db {
                attack
            } else {
                release
            };
            self.env_db = level_db + (self.env_db - level_db) * c;
            let out_db = if self.env_db > threshold_db {
                threshold_db + (self.env_db - threshold_db) / ratio
            } else {
                self.env_db
            };
            let gain_db = (out_db - self.env_db).clamp(-40.0, 24.0);
            let gain = 10f32.powf(gain_db / 20.0) * makeup;
            block[i * 2] *= gain;
            block[i * 2 + 1] *= gain;
        }
    }
}

fn coef(time_ms: f32) -> f32 {
    if time_ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (time_ms * 0.001 * SAMPLE_RATE as f32)).exp()
    }
}

pub struct ChannelDsp {
    gate: GateState,
    compressor: CompressorState,
    rnnoise: Option<RnnoisePair>,
}

impl ChannelDsp {
    pub fn new() -> Self {
        Self {
            gate: GateState::new(),
            compressor: CompressorState::new(),
            rnnoise: None,
        }
    }

    /// Applies the filters in the given order to a stereo block.
    pub fn process(&mut self, filters: &[FilterConfig], block: &mut [f32; BLOCK_SAMPLES]) {
        for filter in filters {
            match filter {
                FilterConfig::NoiseGate {
                    enabled,
                    threshold_db,
                    attack_ms,
                    release_ms,
                } => {
                    if *enabled {
                        self.gate
                            .process(block, *threshold_db, *attack_ms, *release_ms);
                    }
                }
                FilterConfig::NoiseSuppression { enabled } => {
                    if *enabled {
                        if self.rnnoise.is_none() {
                            self.rnnoise = Some(RnnoisePair::new());
                        }
                        if let Some(r) = self.rnnoise.as_mut() {
                            r.process(block);
                        }
                    }
                }
                FilterConfig::Compressor {
                    enabled,
                    threshold_db,
                    ratio,
                    attack_ms,
                    release_ms,
                    makeup_db,
                } => {
                    if *enabled {
                        self.compressor.process(
                            block,
                            *threshold_db,
                            *ratio,
                            *attack_ms,
                            *release_ms,
                            *makeup_db,
                        );
                    }
                }
            }
        }
    }
}

impl Default for ChannelDsp {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_attenuates_quiet_signal() {
        let mut dsp = ChannelDsp::new();
        let filters = vec![FilterConfig::NoiseGate {
            enabled: true,
            threshold_db: -20.0,
            attack_ms: 1.0,
            release_ms: 10.0,
        }];
        for _ in 0..50 {
            let mut block = [0.001f32; BLOCK_SAMPLES];
            dsp.process(&filters, &mut block);
            assert!(block[0].abs() < 0.001);
        }
    }

    #[test]
    fn compressor_reduces_loud_signal() {
        let mut dsp = ChannelDsp::new();
        let filters = vec![FilterConfig::Compressor {
            enabled: true,
            threshold_db: -18.0,
            ratio: 4.0,
            attack_ms: 1.0,
            release_ms: 50.0,
            makeup_db: 0.0,
        }];
        let mut last = 0.5f32;
        for _ in 0..50 {
            let mut block = [0.5f32; BLOCK_SAMPLES];
            dsp.process(&filters, &mut block);
            last = block[0];
        }
        assert!(last < 0.5, "expected compression, got {last}");
    }

    #[test]
    fn disabled_filters_are_noops() {
        let mut dsp = ChannelDsp::new();
        let filters = vec![FilterConfig::NoiseSuppression { enabled: false }];
        let mut block = [0.25f32; BLOCK_SAMPLES];
        dsp.process(&filters, &mut block);
        assert_eq!(block[0], 0.25);
    }
}
