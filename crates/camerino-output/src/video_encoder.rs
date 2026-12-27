use camerino_model::config::{
    ColorRange, ColorSpace, EncoderAq, EncoderCodec, EncoderMultipass, EncoderPreset,
    EncoderProfile, EncoderTune, ResolvedEncoderConfig,
};
use std::ffi::c_int;
use std::os::raw::c_char;

const CAM_VIDEO_BACKEND_NVENC: c_int = 0;
const CAM_VIDEO_BACKEND_X264: c_int = 1;
const CAM_VIDEO_CODEC_H264: c_int = 0;
const CAM_VIDEO_CODEC_HEVC: c_int = 1;

#[repr(C)]
struct CamVideoConfig {
    backend: c_int,
    codec: c_int,
    width: c_int,
    height: c_int,
    fps: c_int,
    bitrate_kbps: c_int,
    cq: c_int,
    keyframe_seconds: c_int,
    preset: c_int,
    tune: c_int,
    profile: c_int,
    b_frames: c_int,
    multipass: c_int,
    lookahead: c_int,
    aq: c_int,
    x264_threads: c_int,
    color_space: c_int,
    color_range: c_int,
}

#[repr(C)]
struct CamVideoPacket {
    data: *mut u8,
    size: usize,
    pts_index: i64,
    dts_index: i64,
    keyframe: c_int,
}

#[repr(C)]
struct CamVideoEncoder {
    _private: [u8; 0],
}

extern "C" {
    fn cam_video_encoder_create(
        cfg: *const CamVideoConfig,
        err: *mut c_char,
        err_len: usize,
    ) -> *mut CamVideoEncoder;
    fn cam_video_encoder_destroy(enc: *mut CamVideoEncoder);
    fn cam_video_encoder_headers(
        enc: *mut CamVideoEncoder,
        buf: *mut u8,
        cap: usize,
        out_len: *mut usize,
        err: *mut c_char,
        err_len: usize,
    ) -> c_int;
    fn cam_video_encoder_encode(
        enc: *mut CamVideoEncoder,
        frame: *const u8,
        frame_index: i64,
        err: *mut c_char,
        err_len: usize,
    ) -> c_int;
    fn cam_video_encoder_flush(
        enc: *mut CamVideoEncoder,
        err: *mut c_char,
        err_len: usize,
    ) -> c_int;
    fn cam_video_encoder_next_packet(enc: *mut CamVideoEncoder, out: *mut CamVideoPacket) -> c_int;
    fn cam_video_encoder_free_packet(pkt: *mut CamVideoPacket);
}

pub struct EncoderParams {
    pub codec: EncoderCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub cq: Option<u32>,
    pub keyframe_seconds: u32,
    pub color_space: ColorSpace,
    pub color_range: ColorRange,
    pub resolved: ResolvedEncoderConfig,
}

#[derive(Debug)]
pub struct EncodedFrame {
    pub payload: Vec<u8>,
    pub timestamp_ms: u32,
    pub keyframe: bool,
}

pub struct VideoEncoder {
    handle: *mut CamVideoEncoder,
    width: usize,
    height: usize,
    fps: u32,
    b_frames: u32,
    is_hevc: bool,
    sequence_header_payload: Vec<u8>,
}

unsafe impl Send for VideoEncoder {}

fn error_text(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    if bytes.is_empty() {
        "video encoder error".to_string()
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

fn preset_code(preset: EncoderPreset) -> c_int {
    match preset {
        EncoderPreset::P1 => 0,
        EncoderPreset::P2 => 1,
        EncoderPreset::P3 => 2,
        EncoderPreset::P4 => 3,
        EncoderPreset::P5 => 4,
        EncoderPreset::P6 => 5,
        EncoderPreset::P7 => 6,
        EncoderPreset::Ultrafast => 7,
        EncoderPreset::Superfast => 8,
        EncoderPreset::Veryfast => 9,
        EncoderPreset::Faster => 10,
        EncoderPreset::Fast => 11,
        EncoderPreset::Medium => 12,
        EncoderPreset::Slow => 13,
        EncoderPreset::Slower => 14,
        EncoderPreset::Veryslow => 15,
        EncoderPreset::Placebo => 16,
    }
}

fn tune_code(tune: EncoderTune) -> c_int {
    match tune {
        EncoderTune::None => 0,
        EncoderTune::Hq => 1,
        EncoderTune::Uhq => 2,
        EncoderTune::Ll => 3,
        EncoderTune::Ull => 4,
        EncoderTune::Lossless => 5,
        EncoderTune::Film => 6,
        EncoderTune::Animation => 7,
        EncoderTune::Grain => 8,
        EncoderTune::Stillimage => 9,
        EncoderTune::Psnr => 10,
        EncoderTune::Ssim => 11,
        EncoderTune::Fastdecode => 12,
        EncoderTune::Zerolatency => 13,
    }
}

fn profile_code(profile: EncoderProfile) -> c_int {
    match profile {
        EncoderProfile::Auto => 0,
        EncoderProfile::Baseline => 1,
        EncoderProfile::Main => 2,
        EncoderProfile::High => 3,
    }
}

fn multipass_code(multipass: EncoderMultipass) -> c_int {
    match multipass {
        EncoderMultipass::Disabled => 0,
        EncoderMultipass::Qres => 1,
        EncoderMultipass::Fullres => 2,
    }
}

fn aq_code(aq: EncoderAq) -> c_int {
    match aq {
        EncoderAq::Off => 0,
        EncoderAq::Spatial => 1,
        EncoderAq::Temporal => 2,
        EncoderAq::SpatialTemporal => 3,
        EncoderAq::Fast => 4,
        EncoderAq::AutoVariance => 5,
        EncoderAq::DarkBias => 6,
    }
}

fn color_space_code(space: ColorSpace) -> c_int {
    match space {
        ColorSpace::Bt709 => 0,
        ColorSpace::Bt601 => 1,
    }
}

fn color_range_code(range: ColorRange) -> c_int {
    match range {
        ColorRange::Limited => 0,
        ColorRange::Full => 1,
    }
}

fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut index = 0usize;
    while index + 3 <= data.len() {
        if data[index] == 0 && data[index + 1] == 0 && data[index + 2] == 1 {
            starts.push(index);
            index += 3;
        } else {
            index += 1;
        }
    }
    let mut nals = Vec::new();
    for (i, start) in starts.iter().enumerate() {
        let nal_start = start + 3;
        if nal_start > data.len() {
            continue;
        }
        let mut nal_end = starts.get(i + 1).copied().unwrap_or(data.len());
        while nal_end > nal_start && data[nal_end - 1] == 0 {
            nal_end -= 1;
        }
        if nal_end > nal_start {
            nals.push(&data[nal_start..nal_end]);
        }
    }
    nals
}

fn h264_type(nal: &[u8]) -> u8 {
    nal.first().map(|b| b & 0x1f).unwrap_or(0)
}

fn hevc_type(nal: &[u8]) -> u8 {
    nal.first().map(|b| (b >> 1) & 0x3f).unwrap_or(0)
}

fn build_avcc(nals: &[&[u8]]) -> Result<Vec<u8>, String> {
    let sps: Vec<&[u8]> = nals
        .iter()
        .copied()
        .filter(|nal| h264_type(nal) == 7)
        .collect();
    let pps: Vec<&[u8]> = nals
        .iter()
        .copied()
        .filter(|nal| h264_type(nal) == 8)
        .collect();
    if sps.is_empty() || pps.is_empty() {
        return Err("missing H.264 SPS/PPS in encoder headers".to_string());
    }
    let first_sps = sps[0];
    if first_sps.len() < 4 {
        return Err("invalid H.264 SPS".to_string());
    }
    let sps_count = sps.len().min(31);
    let pps_count = pps.len().min(255);
    let mut out = vec![
        1,
        first_sps[1],
        first_sps[2],
        first_sps[3],
        0xff,
        0xe0 | sps_count as u8,
    ];
    for nal in sps.iter().take(sps_count) {
        if nal.len() > u16::MAX as usize {
            return Err("H.264 SPS too large".to_string());
        }
        out.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out.push(pps_count as u8);
    for nal in pps.iter().take(pps_count) {
        if nal.len() > u16::MAX as usize {
            return Err("H.264 PPS too large".to_string());
        }
        out.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        out.extend_from_slice(nal);
    }
    Ok(out)
}

struct BitReader {
    data: Vec<u8>,
    bit_pos: usize,
}

impl BitReader {
    fn new(data: &[u8]) -> Self {
        let mut rbsp = Vec::with_capacity(data.len());
        let mut zeros = 0;
        for &byte in data {
            if zeros >= 2 && byte == 3 {
                zeros = 0;
                continue;
            }
            rbsp.push(byte);
            if byte == 0 {
                zeros += 1;
            } else {
                zeros = 0;
            }
        }
        Self {
            data: rbsp,
            bit_pos: 0,
        }
    }

    fn read_bit(&mut self) -> Result<u32, String> {
        let byte_index = self.bit_pos / 8;
        if byte_index >= self.data.len() {
            return Err("truncated HEVC SPS".to_string());
        }
        let bit = (self.data[byte_index] >> (7 - (self.bit_pos % 8))) & 1;
        self.bit_pos += 1;
        Ok(u32::from(bit))
    }

    fn read_bits(&mut self, count: usize) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | self.read_bit()?;
        }
        Ok(value)
    }

    fn read_bits_u64(&mut self, count: usize) -> Result<u64, String> {
        let mut value = 0u64;
        for _ in 0..count {
            value = (value << 1) | u64::from(self.read_bit()?);
        }
        Ok(value)
    }

    fn skip_bits(&mut self, count: usize) -> Result<(), String> {
        for _ in 0..count {
            self.read_bit()?;
        }
        Ok(())
    }

    fn read_ue(&mut self) -> Result<u32, String> {
        let mut leading_zeros = 0usize;
        while self.read_bit()? == 0 {
            leading_zeros += 1;
            if leading_zeros > 31 {
                return Err("invalid HEVC Exp-Golomb value".to_string());
            }
        }
        if leading_zeros == 0 {
            return Ok(0);
        }
        let suffix = self.read_bits(leading_zeros)?;
        Ok((1u32 << leading_zeros) - 1 + suffix)
    }
}

struct HevcSpsInfo {
    profile_space: u8,
    tier: u8,
    profile_idc: u8,
    compatibility: u32,
    constraint: u64,
    level_idc: u8,
    max_sub_layers_minus1: u8,
    temporal_id_nested: u8,
    chroma_format: u8,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
}

fn parse_hevc_sps(sps_nal: &[u8]) -> Result<HevcSpsInfo, String> {
    if sps_nal.len() < 3 {
        return Err("invalid HEVC SPS".to_string());
    }
    let mut reader = BitReader::new(&sps_nal[2..]);
    let _vps_id = reader.read_bits(4)?;
    let max_sub_layers_minus1 = reader.read_bits(3)? as u8;
    let temporal_id_nested = reader.read_bit()? as u8;
    let profile_space = reader.read_bits(2)? as u8;
    let tier = reader.read_bit()? as u8;
    let profile_idc = reader.read_bits(5)? as u8;
    let compatibility = reader.read_bits(32)?;
    let constraint = reader.read_bits_u64(48)?;
    let level_idc = reader.read_bits(8)? as u8;
    let mut profile_present = [false; 8];
    let mut level_present = [false; 8];
    for i in 0..max_sub_layers_minus1 as usize {
        profile_present[i] = reader.read_bit()? == 1;
        level_present[i] = reader.read_bit()? == 1;
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1 as usize..8 {
            reader.skip_bits(2)?;
        }
    }
    for i in 0..max_sub_layers_minus1 as usize {
        if profile_present[i] {
            reader.skip_bits(88)?;
        }
        if level_present[i] {
            reader.skip_bits(8)?;
        }
    }
    let _sps_id = reader.read_ue()?;
    let chroma_format = reader.read_ue()? as u8;
    if chroma_format == 3 {
        let _separate_colour_plane = reader.read_bit()?;
    }
    let _width = reader.read_ue()?;
    let _height = reader.read_ue()?;
    let conformance_window = reader.read_bit()?;
    if conformance_window == 1 {
        for _ in 0..4 {
            let _ = reader.read_ue()?;
        }
    }
    let bit_depth_luma_minus8 = reader.read_ue()? as u8;
    let bit_depth_chroma_minus8 = reader.read_ue()? as u8;
    Ok(HevcSpsInfo {
        profile_space,
        tier,
        profile_idc,
        compatibility,
        constraint,
        level_idc,
        max_sub_layers_minus1,
        temporal_id_nested,
        chroma_format,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
    })
}

fn build_hvcc(nals: &[&[u8]]) -> Result<Vec<u8>, String> {
    let vps: Vec<&[u8]> = nals
        .iter()
        .copied()
        .filter(|nal| hevc_type(nal) == 32)
        .collect();
    let sps: Vec<&[u8]> = nals
        .iter()
        .copied()
        .filter(|nal| hevc_type(nal) == 33)
        .collect();
    let pps: Vec<&[u8]> = nals
        .iter()
        .copied()
        .filter(|nal| hevc_type(nal) == 34)
        .collect();
    if vps.is_empty() || sps.is_empty() || pps.is_empty() {
        return Err("missing HEVC VPS/SPS/PPS in encoder headers".to_string());
    }
    let sps_info = parse_hevc_sps(sps[0])?;
    let mut out = Vec::new();
    out.push(1);
    out.push((sps_info.profile_space << 6) | (sps_info.tier << 5) | sps_info.profile_idc);
    out.extend_from_slice(&sps_info.compatibility.to_be_bytes());
    let constraint_bytes = sps_info.constraint.to_be_bytes();
    out.extend_from_slice(&constraint_bytes[2..]);
    out.push(sps_info.level_idc);
    out.extend_from_slice(&[0xf0, 0x00]);
    out.push(0xfc);
    out.push(0xfc | (sps_info.chroma_format & 0x03));
    out.push(0xf8 | (sps_info.bit_depth_luma_minus8 & 0x07));
    out.push(0xf8 | (sps_info.bit_depth_chroma_minus8 & 0x07));
    out.extend_from_slice(&0u16.to_be_bytes());
    let num_temporal_layers = (sps_info.max_sub_layers_minus1 + 1).min(7);
    out.push((num_temporal_layers << 3) | ((sps_info.temporal_id_nested & 1) << 2) | 3);
    let arrays: [(&[&[u8]], u8); 3] = [(&vps, 32), (&sps, 33), (&pps, 34)];
    let array_count = arrays.iter().filter(|(list, _)| !list.is_empty()).count();
    out.push(array_count as u8);
    for (list, nal_type) in arrays {
        if list.is_empty() {
            continue;
        }
        out.push(0x80 | (nal_type & 0x3f));
        out.extend_from_slice(&(list.len() as u16).to_be_bytes());
        for nal in list {
            if nal.len() > u16::MAX as usize {
                return Err("HEVC parameter set too large".to_string());
            }
            out.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            out.extend_from_slice(nal);
        }
    }
    Ok(out)
}

fn write_i24_signed(value: i32) -> [u8; 3] {
    let bytes = value.to_be_bytes();
    [bytes[1], bytes[2], bytes[3]]
}

fn append_nals(out: &mut Vec<u8>, nals: &[&[u8]]) -> Result<usize, String> {
    let mut count = 0;
    for nal in nals {
        if nal.len() > u32::MAX as usize {
            return Err("video NAL too large".to_string());
        }
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
        count += 1;
    }
    Ok(count)
}

fn round_index_to_ms(index: i64, fps: u32) -> i64 {
    let fps = i64::from(fps.max(1));
    let scaled = index.saturating_mul(1000);
    if scaled >= 0 {
        (scaled + fps / 2) / fps
    } else {
        -((-scaled + fps / 2) / fps)
    }
}

impl VideoEncoder {
    pub fn new(params: &EncoderParams) -> Result<Self, String> {
        if let Some(cq) = params.cq {
            if cq > 51 {
                return Err(format!("recording quality {cq} is out of range (0-51)"));
            }
        }
        let is_hevc = params.codec == EncoderCodec::HevcNvenc;
        let backend = if params.codec == EncoderCodec::LibX264 {
            CAM_VIDEO_BACKEND_X264
        } else {
            CAM_VIDEO_BACKEND_NVENC
        };
        let cfg = CamVideoConfig {
            backend,
            codec: if is_hevc {
                CAM_VIDEO_CODEC_HEVC
            } else {
                CAM_VIDEO_CODEC_H264
            },
            width: params.width as c_int,
            height: params.height as c_int,
            fps: params.fps.max(1) as c_int,
            bitrate_kbps: params.bitrate_kbps as c_int,
            cq: params.cq.map(|value| value as c_int).unwrap_or(-1),
            keyframe_seconds: params.keyframe_seconds.max(1) as c_int,
            preset: preset_code(params.resolved.preset),
            tune: tune_code(params.resolved.tune),
            profile: profile_code(params.resolved.encoder_profile),
            b_frames: params.resolved.b_frames as c_int,
            multipass: multipass_code(params.resolved.multipass),
            lookahead: params.resolved.lookahead,
            aq: aq_code(params.resolved.aq),
            x264_threads: params.resolved.x264_threads as c_int,
            color_space: color_space_code(params.color_space),
            color_range: color_range_code(params.color_range),
        };
        let mut err = [0 as c_char; 512];
        let handle = unsafe { cam_video_encoder_create(&cfg, err.as_mut_ptr(), err.len()) };
        if handle.is_null() {
            return Err(error_text(&err));
        }
        let mut headers = vec![0u8; 65536];
        let mut headers_len = 0usize;
        let result = unsafe {
            cam_video_encoder_headers(
                handle,
                headers.as_mut_ptr(),
                headers.len(),
                &mut headers_len,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if result != 0 {
            let reason = error_text(&err);
            unsafe {
                cam_video_encoder_destroy(handle);
            }
            return Err(reason);
        }
        headers.truncate(headers_len);
        let nals = split_annex_b(&headers);
        let config = if is_hevc {
            build_hvcc(&nals)
        } else {
            build_avcc(&nals)
        };
        let config = match config {
            Ok(config) => config,
            Err(reason) => {
                unsafe {
                    cam_video_encoder_destroy(handle);
                }
                return Err(reason);
            }
        };
        let mut sequence_header_payload = Vec::new();
        if is_hevc {
            sequence_header_payload.extend_from_slice(&[0x90, b'h', b'v', b'c', b'1']);
        } else {
            sequence_header_payload.extend_from_slice(&[0x17, 0x00, 0, 0, 0]);
        }
        sequence_header_payload.extend_from_slice(&config);
        Ok(Self {
            handle,
            width: params.width as usize,
            height: params.height as usize,
            fps: params.fps.max(1),
            b_frames: params.resolved.b_frames,
            is_hevc,
            sequence_header_payload,
        })
    }

    pub fn sequence_header_payload(&self) -> &[u8] {
        &self.sequence_header_payload
    }

    fn build_frame_payload(
        &self,
        nals: &[&[u8]],
        keyframe: bool,
        cts_ms: i32,
    ) -> Result<Option<Vec<u8>>, String> {
        let filtered: Vec<&[u8]> = if self.is_hevc {
            nals.iter()
                .copied()
                .filter(|nal| !matches!(hevc_type(nal), 32..=35))
                .collect()
        } else {
            nals.iter()
                .copied()
                .filter(|nal| !matches!(h264_type(nal), 7..=9))
                .collect()
        };
        if filtered.is_empty() {
            return Ok(None);
        }
        let mut payload = Vec::new();
        let frame_type = if keyframe { 1u8 } else { 2u8 };
        if self.is_hevc {
            let packet_type = if cts_ms == 0 { 3u8 } else { 1u8 };
            payload.push(0x80 | (frame_type << 4) | packet_type);
            payload.extend_from_slice(b"hvc1");
            if packet_type == 1 {
                payload.extend_from_slice(&write_i24_signed(cts_ms));
            }
        } else {
            payload.push((frame_type << 4) | 7);
            payload.push(1);
            payload.extend_from_slice(&write_i24_signed(cts_ms));
        }
        append_nals(&mut payload, &filtered)?;
        Ok(Some(payload))
    }

    fn drain_packets(&mut self) -> Result<Vec<EncodedFrame>, String> {
        let mut frames = Vec::new();
        loop {
            let mut packet = CamVideoPacket {
                data: std::ptr::null_mut(),
                size: 0,
                pts_index: 0,
                dts_index: 0,
                keyframe: 0,
            };
            let has_packet = unsafe { cam_video_encoder_next_packet(self.handle, &mut packet) };
            if has_packet == 0 {
                break;
            }
            let data = if packet.data.is_null() || packet.size == 0 {
                Vec::new()
            } else {
                unsafe { std::slice::from_raw_parts(packet.data, packet.size).to_vec() }
            };
            let pts_index = packet.pts_index;
            let dts_index = packet.dts_index;
            let keyframe_hint = packet.keyframe != 0;
            unsafe {
                cam_video_encoder_free_packet(&mut packet);
            }
            if data.is_empty() {
                continue;
            }
            let dts_ms = round_index_to_ms(dts_index, self.fps);
            let pts_ms =
                round_index_to_ms(pts_index.saturating_add(i64::from(self.b_frames)), self.fps);
            let cts_ms = pts_ms.saturating_sub(dts_ms);
            if cts_ms < i32::MIN as i64 / 2 || cts_ms > i32::MAX as i64 / 2 {
                return Err("video composition time out of range".to_string());
            }
            if dts_ms < 0 || dts_ms > u32::MAX as i64 {
                return Err(format!("video timestamp out of range: {dts_ms}"));
            }
            let nals = split_annex_b(&data);
            let has_idr = if self.is_hevc {
                nals.iter().any(|nal| matches!(hevc_type(nal), 19 | 20))
            } else {
                nals.iter().any(|nal| h264_type(nal) == 5)
            };
            let keyframe = keyframe_hint || has_idr;
            if let Some(payload) = self.build_frame_payload(&nals, keyframe, cts_ms as i32)? {
                frames.push(EncodedFrame {
                    payload,
                    timestamp_ms: dts_ms as u32,
                    keyframe,
                });
            }
        }
        Ok(frames)
    }

    pub fn encode_frame(
        &mut self,
        frame: &[u8],
        frame_index: u64,
    ) -> Result<Vec<EncodedFrame>, String> {
        let expected = self.width * self.height * 3 / 2;
        if frame.len() != expected {
            return Err(format!(
                "video frame has {} bytes, expected {expected}",
                frame.len()
            ));
        }
        let mut err = [0 as c_char; 512];
        let result = unsafe {
            cam_video_encoder_encode(
                self.handle,
                frame.as_ptr(),
                frame_index as i64,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        if result != 0 {
            return Err(error_text(&err));
        }
        self.drain_packets()
    }

    pub fn flush(&mut self) -> Result<Vec<EncodedFrame>, String> {
        let mut err = [0 as c_char; 512];
        let result = unsafe { cam_video_encoder_flush(self.handle, err.as_mut_ptr(), err.len()) };
        if result != 0 {
            return Err(error_text(&err));
        }
        self.drain_packets()
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                cam_video_encoder_destroy(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_annex_b_nals() {
        let data = [0, 0, 0, 1, 0x65, 1, 2, 3, 0, 0, 1, 0x41, 4, 5, 0, 0];
        let nals = split_annex_b(&data);
        assert_eq!(nals.len(), 2);
        assert_eq!(nals[0], &[0x65, 1, 2, 3]);
        assert_eq!(nals[1], &[0x41, 4, 5]);
    }

    #[test]
    fn builds_avcc_from_sps_and_pps() {
        let sps = [0x67, 0x42, 0x00, 0x1e, 0xaa];
        let pps = [0x68, 0xce, 0x3c, 0x80];
        let avcc = build_avcc(&[&sps, &pps]).unwrap();
        assert_eq!(&avcc[..8], &[1, 0x42, 0x00, 0x1e, 0xff, 0xe1, 0x00, 0x05]);
        assert_eq!(&avcc[8..13], &sps);
        assert_eq!(avcc[13], 1);
        assert_eq!(&avcc[14..16], &[0, 4]);
        assert_eq!(&avcc[16..], &pps);
    }

    #[test]
    fn x264_encoder_outputs_all_frames_keyframes_and_color_vui() {
        use camerino_model::config::{EncoderConfig, EncoderOutput};
        use std::process::Command;
        let encoder_config = EncoderConfig {
            tune: Some(EncoderTune::None),
            b_frames: Some(2),
            x264_threads: Some(2),
            ..Default::default()
        };
        let resolved = encoder_config.resolved(EncoderCodec::LibX264, EncoderOutput::Streaming);
        let params = EncoderParams {
            codec: EncoderCodec::LibX264,
            width: 320,
            height: 180,
            fps: 20,
            bitrate_kbps: 500,
            cq: None,
            keyframe_seconds: 1,
            color_space: ColorSpace::Bt601,
            color_range: ColorRange::Full,
            resolved,
        };
        let mut encoder = VideoEncoder::new(&params).unwrap();
        let frame = vec![128u8; 320 * 180 * 3 / 2];
        let mut frames = Vec::new();
        for index in 0..25u64 {
            frames.extend(encoder.encode_frame(&frame, index).unwrap());
        }
        frames.extend(encoder.flush().unwrap());
        assert_eq!(frames.len(), 25);
        assert!(frames[0].keyframe);
        assert_eq!(frames[0].timestamp_ms, 0);
        assert!(frames
            .iter()
            .any(|frame| frame.timestamp_ms >= 1000 && frame.keyframe));
        for pair in frames.windows(2) {
            assert!(pair[1].timestamp_ms >= pair[0].timestamp_ms);
        }
        assert_eq!(&frames[0].payload[..2], &[0x17, 0x01]);

        fn flv_tag(out: &mut Vec<u8>, timestamp: u32, payload: &[u8]) {
            let size = payload.len() as u32;
            out.push(9);
            out.extend_from_slice(&size.to_be_bytes()[1..]);
            out.extend_from_slice(&timestamp.to_be_bytes()[1..]);
            out.push((timestamp >> 24) as u8);
            out.extend_from_slice(&[0, 0, 0]);
            out.extend_from_slice(payload);
            out.extend_from_slice(&(11 + size).to_be_bytes());
        }
        let mut flv = Vec::new();
        flv.extend_from_slice(&[b'F', b'L', b'V', 1, 5, 0, 0, 0, 9, 0, 0, 0, 0]);
        flv_tag(&mut flv, 0, encoder.sequence_header_payload());
        for frame in &frames {
            flv_tag(&mut flv, frame.timestamp_ms, &frame.payload);
        }
        let path =
            std::env::temp_dir().join(format!("camerino-x264-vui-test-{}.flv", std::process::id()));
        std::fs::write(&path, &flv).unwrap();
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,color_range,color_space,color_transfer,color_primaries",
                "-of",
                "default=nw=1",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let _ = std::fs::remove_file(&path);
        assert!(text.contains("codec_name=h264"), "{text}");
        assert!(text.contains("color_range=pc"), "{text}");
        assert!(text.contains("color_space=smpte170m"), "{text}");
    }

    #[test]
    fn quality_mode_encodes_decodable_frames_for_all_codecs() {
        use camerino_model::config::{EncoderConfig, EncoderOutput};
        use std::process::Command;

        fn flv_tag(out: &mut Vec<u8>, timestamp: u32, payload: &[u8]) {
            let size = payload.len() as u32;
            out.push(9);
            out.extend_from_slice(&size.to_be_bytes()[1..]);
            out.extend_from_slice(&timestamp.to_be_bytes()[1..]);
            out.push((timestamp >> 24) as u8);
            out.extend_from_slice(&[0, 0, 0]);
            out.extend_from_slice(payload);
            out.extend_from_slice(&(11 + size).to_be_bytes());
        }

        for codec in [
            EncoderCodec::LibX264,
            EncoderCodec::H264Nvenc,
            EncoderCodec::HevcNvenc,
        ] {
            let resolved = EncoderConfig::default().resolved(codec, EncoderOutput::Recording);
            let params = EncoderParams {
                codec,
                width: 320,
                height: 180,
                fps: 20,
                bitrate_kbps: 0,
                cq: Some(25),
                keyframe_seconds: 1,
                color_space: ColorSpace::Bt709,
                color_range: ColorRange::Limited,
                resolved,
            };
            let mut encoder =
                VideoEncoder::new(&params).unwrap_or_else(|e| panic!("{codec:?}: {e}"));
            let frame = vec![128u8; 320 * 180 * 3 / 2];
            let mut frames = Vec::new();
            for index in 0..25u64 {
                frames.extend(
                    encoder
                        .encode_frame(&frame, index)
                        .unwrap_or_else(|e| panic!("{codec:?} frame {index}: {e}")),
                );
            }
            frames.extend(encoder.flush().unwrap());
            assert_eq!(frames.len(), 25, "{codec:?}: expected all frames");
            assert!(frames[0].keyframe);
            for pair in frames.windows(2) {
                assert!(pair[1].timestamp_ms >= pair[0].timestamp_ms);
            }

            let mut flv = Vec::new();
            flv.extend_from_slice(&[b'F', b'L', b'V', 1, 5, 0, 0, 0, 9, 0, 0, 0, 0]);
            flv_tag(&mut flv, 0, encoder.sequence_header_payload());
            for encoded in &frames {
                flv_tag(&mut flv, encoded.timestamp_ms, &encoded.payload);
            }
            let path = std::env::temp_dir().join(format!(
                "camerino-quality-test-{codec:?}-{}.flv",
                std::process::id()
            ));
            std::fs::write(&path, &flv).unwrap();
            let decode = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&path)
                .args(["-f", "null", "-"])
                .output()
                .unwrap();
            let _ = std::fs::remove_file(&path);
            assert!(
                decode.status.success(),
                "{codec:?} quality decode failed: {}",
                String::from_utf8_lossy(&decode.stderr)
            );
            assert!(
                decode.stderr.is_empty(),
                "{codec:?} quality decode warnings: {}",
                String::from_utf8_lossy(&decode.stderr)
            );
        }

        let out_of_range = VideoEncoder::new(&EncoderParams {
            codec: EncoderCodec::LibX264,
            width: 320,
            height: 180,
            fps: 20,
            bitrate_kbps: 0,
            cq: Some(52),
            keyframe_seconds: 1,
            color_space: ColorSpace::Bt709,
            color_range: ColorRange::Limited,
            resolved: EncoderConfig::default()
                .resolved(EncoderCodec::LibX264, EncoderOutput::Recording),
        });
        assert!(out_of_range.is_err());
    }

    #[test]
    fn x264_encodes_packed_nv12_with_non_uniform_chroma() {
        use camerino_model::config::{EncoderConfig, EncoderOutput};
        use std::process::Command;

        fn flv_tag(out: &mut Vec<u8>, timestamp: u32, payload: &[u8]) {
            let size = payload.len() as u32;
            out.push(9);
            out.extend_from_slice(&size.to_be_bytes()[1..]);
            out.extend_from_slice(&timestamp.to_be_bytes()[1..]);
            out.push((timestamp >> 24) as u8);
            out.extend_from_slice(&[0, 0, 0]);
            out.extend_from_slice(payload);
            out.extend_from_slice(&(11 + size).to_be_bytes());
        }

        // Width deliberately not a multiple of 16 so x264's picture stride can
        // differ from the packed frame row width.
        let width = 324usize;
        let height = 180usize;
        let encoder_config = EncoderConfig {
            tune: Some(EncoderTune::None),
            b_frames: Some(0),
            x264_threads: Some(2),
            ..Default::default()
        };
        let resolved = encoder_config.resolved(EncoderCodec::LibX264, EncoderOutput::Recording);
        let params = EncoderParams {
            codec: EncoderCodec::LibX264,
            width: width as u32,
            height: height as u32,
            fps: 20,
            bitrate_kbps: 0,
            cq: Some(10),
            keyframe_seconds: 1,
            color_space: ColorSpace::Bt709,
            color_range: ColorRange::Full,
            resolved,
        };
        let mut encoder = VideoEncoder::new(&params).unwrap();
        let mut frame = vec![128u8; width * height * 3 / 2];
        for y in 0..height {
            for x in 0..width {
                frame[y * width + x] = if x < width / 2 { 200 } else { 80 };
            }
        }
        for y in 0..height / 2 {
            for cx in 0..width / 2 {
                let (u, v) = if cx < width / 4 {
                    (64u8, 240u8)
                } else {
                    (200u8, 64u8)
                };
                let idx = width * height + y * width + cx * 2;
                frame[idx] = u;
                frame[idx + 1] = v;
            }
        }
        let mut frames = Vec::new();
        for index in 0..5u64 {
            frames.extend(encoder.encode_frame(&frame, index).unwrap());
        }
        frames.extend(encoder.flush().unwrap());

        let mut flv = Vec::new();
        flv.extend_from_slice(&[b'F', b'L', b'V', 1, 5, 0, 0, 0, 9, 0, 0, 0, 0]);
        flv_tag(&mut flv, 0, encoder.sequence_header_payload());
        for encoded in &frames {
            flv_tag(&mut flv, encoded.timestamp_ms, &encoded.payload);
        }
        let path = std::env::temp_dir().join(format!(
            "camerino-x264-nv12-test-{}.flv",
            std::process::id()
        ));
        std::fs::write(&path, &flv).unwrap();
        let decode = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(
            decode.status.success(),
            "x264 NV12 decode failed: {}",
            String::from_utf8_lossy(&decode.stderr)
        );
        assert_eq!(decode.stdout.len(), width * height * 3);
        let pixel = |x: usize, y: usize| {
            let offset = (y * width + x) * 3;
            [
                decode.stdout[offset],
                decode.stdout[offset + 1],
                decode.stdout[offset + 2],
            ]
        };
        let left = pixel(60, 90);
        let right = pixel(280, 90);
        assert!(
            left[0] > 180 && left[2] < 130,
            "left pixel should be reddish: {left:?}"
        );
        assert!(
            right[2] > 160 && right[0] < 80,
            "right pixel should be bluish: {right:?}"
        );
    }
}
