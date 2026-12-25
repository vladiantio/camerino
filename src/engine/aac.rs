use std::collections::VecDeque;
use std::ffi::c_void;
use std::os::raw::{c_int, c_uint};
use std::ptr;

const AACENC_OK: u32 = 0;
const AACENC_AOT: c_int = 0x0100;
const AACENC_BITRATE: c_int = 0x0101;
const AACENC_BITRATEMODE: c_int = 0x0102;
const AACENC_SAMPLERATE: c_int = 0x0103;
const AACENC_CHANNELMODE: c_int = 0x0106;
const AACENC_AFTERBURNER: c_int = 0x0200;
const AACENC_TRANSMUX: c_int = 0x0300;

const AOT_AAC_LC: c_int = 2;
const TRANSMUX_RAW: c_int = 0;
const CHANNEL_MODE_STEREO: c_int = 2;

const IN_AUDIO_DATA: c_int = 0;
const OUT_BITSTREAM_DATA: c_int = 3;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

type AacEncoderHandle = *mut c_void;

#[repr(C)]
struct AacEncBufDesc {
    num_bufs: c_int,
    bufs: *mut *mut c_void,
    buffer_identifiers: *mut c_int,
    buf_sizes: *mut c_int,
    buf_el_sizes: *mut c_int,
}

#[repr(C)]
struct AacEncInArgs {
    num_in_samples: c_int,
    num_anc_bytes: c_int,
}

#[repr(C)]
struct AacEncOutArgs {
    num_out_bytes: c_int,
    num_in_samples: c_int,
    num_anc_bytes: c_int,
    bit_res_state: c_int,
}

#[repr(C)]
struct AacEncInfoStruct {
    max_out_buf_bytes: c_uint,
    max_anc_bytes: c_uint,
    in_buf_fill_level: c_uint,
    input_channels: c_uint,
    frame_length: c_uint,
    n_delay: c_uint,
    n_delay_core: c_uint,
    conf_buf: [u8; 64],
    conf_size: c_uint,
}

#[link(name = "fdk-aac")]
extern "C" {
    fn aacEncOpen(
        ph_aac_encoder: *mut AacEncoderHandle,
        enc_modules: c_uint,
        max_channels: c_uint,
    ) -> c_uint;
    fn aacEncClose(ph_aac_encoder: *mut AacEncoderHandle) -> c_uint;
    fn aacEncoder_SetParam(h: AacEncoderHandle, param: c_int, value: c_int) -> c_uint;
    fn aacEncInfo(h: AacEncoderHandle, info: *mut AacEncInfoStruct) -> c_uint;
    fn aacEncEncode(
        h: AacEncoderHandle,
        in_buf_desc: *const AacEncBufDesc,
        out_buf_desc: *const AacEncBufDesc,
        in_args: *const AacEncInArgs,
        out_args: *mut AacEncOutArgs,
    ) -> c_uint;
}

fn error_name(code: u32) -> String {
    match code {
        0x0001 => "invalid handle".to_string(),
        0x0002 => "invalid parameter".to_string(),
        0x0020 => "memory allocation failed".to_string(),
        0x0021 => "unsupported parameter".to_string(),
        0x0022 => "invalid configuration".to_string(),
        0x0040..=0x0045 => format!("initialization error 0x{code:04x}"),
        0x0060 => "encoding error".to_string(),
        0x0080 => "end of file".to_string(),
        other => format!("error 0x{other:04x}"),
    }
}

pub struct AacEncoder {
    handle: AacEncoderHandle,
    frame_length: usize,
    channels: usize,
    max_out_bytes: usize,
    config: Vec<u8>,
    pending: VecDeque<i16>,
}

unsafe impl Send for AacEncoder {}

impl AacEncoder {
    pub fn new(bitrate_kbps: u32) -> Result<Self, String> {
        if bitrate_kbps == 0 {
            return Err("AAC bitrate must be greater than zero".to_string());
        }
        let mut handle: AacEncoderHandle = ptr::null_mut();
        let err = unsafe { aacEncOpen(&mut handle, 0, CHANNELS as c_uint) };
        if err != AACENC_OK {
            return Err(format!("AAC encoder open failed: {}", error_name(err)));
        }
        let mut encoder = Self {
            handle,
            frame_length: 1024,
            channels: CHANNELS,
            max_out_bytes: 8192,
            config: Vec::new(),
            pending: VecDeque::new(),
        };
        encoder.configure(bitrate_kbps)?;
        Ok(encoder)
    }

    fn configure(&mut self, bitrate_kbps: u32) -> Result<(), String> {
        let params = [
            (AACENC_AOT, AOT_AAC_LC),
            (
                AACENC_BITRATE,
                bitrate_kbps.saturating_mul(1000).min(i32::MAX as u32) as c_int,
            ),
            (AACENC_BITRATEMODE, 0),
            (AACENC_SAMPLERATE, SAMPLE_RATE as c_int),
            (AACENC_CHANNELMODE, CHANNEL_MODE_STEREO),
            (AACENC_AFTERBURNER, 1),
            (AACENC_TRANSMUX, TRANSMUX_RAW),
        ];
        for (param, value) in params {
            let err = unsafe { aacEncoder_SetParam(self.handle, param, value) };
            if err != AACENC_OK {
                return Err(format!(
                    "AAC encoder parameter 0x{param:04x}={value} failed: {}",
                    error_name(err)
                ));
            }
        }
        let err = unsafe {
            aacEncEncode(
                self.handle,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
            )
        };
        if err != AACENC_OK {
            return Err(format!("AAC encoder init failed: {}", error_name(err)));
        }
        let mut info: AacEncInfoStruct = unsafe { std::mem::zeroed() };
        let err = unsafe { aacEncInfo(self.handle, &mut info) };
        if err != AACENC_OK {
            return Err(format!("AAC encoder info failed: {}", error_name(err)));
        }
        if info.frame_length == 0 || info.input_channels as usize != self.channels {
            return Err(format!(
                "AAC encoder reported invalid frame length {} and {} channels",
                info.frame_length, info.input_channels
            ));
        }
        self.frame_length = info.frame_length as usize;
        let conf_size = (info.conf_size as usize).min(info.conf_buf.len());
        if conf_size == 0 {
            return Err("AAC encoder returned an empty AudioSpecificConfig".to_string());
        }
        self.config = info.conf_buf[..conf_size].to_vec();
        self.max_out_bytes = (info.max_out_buf_bytes as usize).max(8192);
        Ok(())
    }

    pub fn config(&self) -> &[u8] {
        &self.config
    }

    pub fn frame_length(&self) -> usize {
        self.frame_length
    }

    fn encode_frame(&mut self, input: &mut [i16]) -> Result<(usize, Vec<u8>), String> {
        let mut in_bufs = [input.as_mut_ptr() as *mut c_void];
        let mut in_ids = [IN_AUDIO_DATA];
        let mut in_sizes = [std::mem::size_of_val(input) as c_int];
        let mut in_el_sizes = [std::mem::size_of::<i16>() as c_int];
        let in_desc = AacEncBufDesc {
            num_bufs: 1,
            bufs: in_bufs.as_mut_ptr(),
            buffer_identifiers: in_ids.as_mut_ptr(),
            buf_sizes: in_sizes.as_mut_ptr(),
            buf_el_sizes: in_el_sizes.as_mut_ptr(),
        };
        let mut out_buf = vec![0u8; self.max_out_bytes];
        let mut out_bufs = [out_buf.as_mut_ptr() as *mut c_void];
        let mut out_ids = [OUT_BITSTREAM_DATA];
        let mut out_sizes = [out_buf.len() as c_int];
        let mut out_el_sizes = [1 as c_int];
        let out_desc = AacEncBufDesc {
            num_bufs: 1,
            bufs: out_bufs.as_mut_ptr(),
            buffer_identifiers: out_ids.as_mut_ptr(),
            buf_sizes: out_sizes.as_mut_ptr(),
            buf_el_sizes: out_el_sizes.as_mut_ptr(),
        };
        let in_args = AacEncInArgs {
            num_in_samples: input.len() as c_int,
            num_anc_bytes: 0,
        };
        let mut out_args = AacEncOutArgs {
            num_out_bytes: 0,
            num_in_samples: 0,
            num_anc_bytes: 0,
            bit_res_state: 0,
        };
        let err =
            unsafe { aacEncEncode(self.handle, &in_desc, &out_desc, &in_args, &mut out_args) };
        if err != AACENC_OK {
            return Err(format!("AAC encode failed: {}", error_name(err)));
        }
        if out_args.num_in_samples < 0 || out_args.num_in_samples as usize > input.len() {
            return Err(format!(
                "AAC encoder consumed an invalid sample count: {}",
                out_args.num_in_samples
            ));
        }
        let out_bytes = (out_args.num_out_bytes.max(0) as usize).min(out_buf.len());
        let frame = if out_bytes > 0 {
            out_buf.truncate(out_bytes);
            out_buf
        } else {
            Vec::new()
        };
        Ok((out_args.num_in_samples as usize, frame))
    }

    /// Converts interleaved stereo f32 PCM blocks and returns the raw AAC
    /// access units completed by the new samples.
    pub fn encode(&mut self, block: &[f32]) -> Result<Vec<Vec<u8>>, String> {
        for pair in block.as_chunks::<2>().0 {
            for sample in pair {
                let value = if sample.is_finite() { *sample } else { 0.0 };
                let clamped = value.clamp(-1.0, 1.0);
                self.pending.push_back((clamped * 32767.0).round() as i16);
            }
        }
        let frame_samples = self.frame_length * self.channels;
        let mut frames = Vec::new();
        while self.pending.len() >= frame_samples {
            let mut input: Vec<i16> = self.pending.iter().take(frame_samples).copied().collect();
            let (consumed, frame) = self.encode_frame(&mut input)?;
            if consumed == 0 {
                return Err("AAC encoder made no progress".to_string());
            }
            self.pending.drain(..consumed);
            if !frame.is_empty() {
                frames.push(frame);
            }
        }
        Ok(frames)
    }
}

impl Drop for AacEncoder {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                aacEncClose(&mut self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aac_encoder_produces_config_and_frames() {
        let mut encoder = AacEncoder::new(160).unwrap();
        assert_eq!(encoder.frame_length(), 1024);
        assert_eq!(encoder.config().len(), 2);
        assert_eq!(encoder.config()[0], 0x11);
        assert_eq!(encoder.config()[1], 0x90);
        let mut frames = Vec::new();
        let block = vec![0.0f32; 960 * 2];
        for _ in 0..60 {
            frames.extend(encoder.encode(&block).unwrap());
        }
        assert!(
            frames.len() >= 50,
            "expected AAC frames, got {}",
            frames.len()
        );
        assert!(frames.iter().all(|frame| !frame.is_empty()));
    }
}
