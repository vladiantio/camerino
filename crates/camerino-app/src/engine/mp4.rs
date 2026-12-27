use std::fs::File;
use std::io::Write;
use std::path::Path;

const VIDEO_TIMESCALE: u32 = 90_000;
const AUDIO_TIMESCALE: u32 = 48_000;
const VIDEO_SAMPLE_FLAGS_KEY: u32 = 0x0200_0000;
const VIDEO_SAMPLE_FLAGS_INTER: u32 = 0x0101_0000;
const AUDIO_SAMPLE_FLAGS: u32 = 0x0200_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    Avc,
    Hevc,
}

pub struct AudioTrackConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub frame_length: u32,
    pub bitrate_bps: u32,
    pub config: Vec<u8>,
    pub title: Option<String>,
}

struct PendingSample {
    data: Vec<u8>,
    duration: u32,
    composition_offset: i32,
    flags: u32,
}

struct VideoTrack {
    id: u32,
    width: u32,
    height: u32,
    codec: VideoCodec,
    config: Vec<u8>,
    nominal_duration: u32,
    base_timestamp_ms: Option<u32>,
    last_dts: Option<u64>,
    decode_time: u64,
    pending: Vec<PendingSample>,
}

struct AudioTrack {
    id: u32,
    sample_rate: u32,
    channels: u16,
    frame_length: u32,
    bitrate_bps: u32,
    config: Vec<u8>,
    title: Option<String>,
    decode_time: u64,
    pending: Vec<PendingSample>,
}

pub struct FragmentedMp4Writer {
    file: File,
    width: u32,
    height: u32,
    fps: u32,
    video: Option<VideoTrack>,
    audio: Vec<AudioTrack>,
    fragment_sequence: u32,
    initialized: bool,
}

enum FineVideo<'a> {
    Sequence {
        codec: VideoCodec,
        config: &'a [u8],
    },
    Sample {
        keyframe: bool,
        composition_time_ms: i32,
        data: &'a [u8],
    },
    Ignore,
}

fn read_i24_signed(bytes: &[u8]) -> i32 {
    let value = ((bytes[0] as i32) << 16) | ((bytes[1] as i32) << 8) | bytes[2] as i32;
    if value & 0x0080_0000 != 0 {
        value | !0x00ff_ffff
    } else {
        value
    }
}

fn parse_flv_video(payload: &[u8]) -> Result<FineVideo<'_>, String> {
    if payload.is_empty() {
        return Err("empty FLV video tag".to_string());
    }
    let first = payload[0];
    if first & 0x80 != 0 {
        let frame_type = (first >> 4) & 0x07;
        let packet_type = first & 0x0f;
        if payload.len() < 5 {
            return Err("truncated enhanced FLV video tag".to_string());
        }
        if &payload[1..5] != b"hvc1" && &payload[1..5] != b"hev1" {
            return Err("unsupported enhanced FLV video fourcc".to_string());
        }
        match packet_type {
            0 => {
                if payload.len() <= 5 {
                    return Err("empty HEVC decoder configuration".to_string());
                }
                Ok(FineVideo::Sequence {
                    codec: VideoCodec::Hevc,
                    config: &payload[5..],
                })
            }
            1 => {
                if payload.len() < 8 {
                    return Err("truncated enhanced FLV video tag".to_string());
                }
                let cts = read_i24_signed(&payload[5..8]);
                Ok(FineVideo::Sample {
                    keyframe: frame_type == 1,
                    composition_time_ms: cts,
                    data: &payload[8..],
                })
            }
            3 => Ok(FineVideo::Sample {
                keyframe: frame_type == 1,
                composition_time_ms: 0,
                data: &payload[5..],
            }),
            _ => Ok(FineVideo::Ignore),
        }
    } else {
        let frame_type = (first >> 4) & 0x0f;
        let codec_id = first & 0x0f;
        if codec_id != 7 {
            return Ok(FineVideo::Ignore);
        }
        if payload.len() < 5 {
            return Err("truncated AVC FLV video tag".to_string());
        }
        let packet_type = payload[1];
        match packet_type {
            0 => {
                if payload.len() <= 5 {
                    return Err("empty AVC decoder configuration".to_string());
                }
                Ok(FineVideo::Sequence {
                    codec: VideoCodec::Avc,
                    config: &payload[5..],
                })
            }
            1 => {
                let cts = read_i24_signed(&payload[2..5]);
                Ok(FineVideo::Sample {
                    keyframe: frame_type == 1,
                    composition_time_ms: cts,
                    data: &payload[5..],
                })
            }
            _ => Ok(FineVideo::Ignore),
        }
    }
}

fn be_box(kind: &[u8; 4], payload: Vec<u8>) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(&payload);
    out
}

fn full_box(kind: &[u8; 4], version: u8, flags: u32, payload: Vec<u8>) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.push(version);
    body.push(((flags >> 16) & 0xff) as u8);
    body.push(((flags >> 8) & 0xff) as u8);
    body.push((flags & 0xff) as u8);
    body.extend_from_slice(&payload);
    be_box(kind, body)
}

fn concat_boxes(boxes: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = boxes.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for b in boxes {
        out.extend_from_slice(b);
    }
    out
}

fn identity_matrix() -> [u8; 36] {
    let values: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
    let mut out = [0u8; 36];
    for (i, value) in values.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&value.to_be_bytes());
    }
    out
}

fn tkhd_box(track_id: u32, is_video: bool, width: u32, height: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(80);
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&track_id.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&[0u8; 8]);
    p.extend_from_slice(&0u16.to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes());
    p.extend_from_slice(&(if is_video { 0u16 } else { 0x0100 }).to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes());
    p.extend_from_slice(&identity_matrix());
    p.extend_from_slice(&(if is_video { width << 16 } else { 0 }).to_be_bytes());
    p.extend_from_slice(&(if is_video { height << 16 } else { 0 }).to_be_bytes());
    full_box(b"tkhd", 0, 0x0000_0007, p)
}

fn mdhd_box(timescale: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(20);
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&timescale.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0x55c4u16.to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes());
    full_box(b"mdhd", 0, 0, p)
}

fn hdlr_box(handler: &[u8; 4], name: &str) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(handler);
    p.extend_from_slice(&[0u8; 12]);
    p.extend_from_slice(name.as_bytes());
    p.push(0);
    full_box(b"hdlr", 0, 0, p)
}

fn dref_box() -> Vec<u8> {
    let url_box = be_box(b"url ", vec![0, 0, 0, 1]);
    let mut p = Vec::new();
    p.extend_from_slice(&1u32.to_be_bytes());
    p.extend_from_slice(&url_box);
    let dref = full_box(b"dref", 0, 0, p);
    be_box(b"dinf", dref)
}

fn empty_stbl_boxes(stsd: Vec<u8>) -> Vec<u8> {
    let stts = full_box(b"stts", 0, 0, 0u32.to_be_bytes().to_vec());
    let stsc = full_box(b"stsc", 0, 0, 0u32.to_be_bytes().to_vec());
    let mut stsz_payload = Vec::new();
    stsz_payload.extend_from_slice(&0u32.to_be_bytes());
    stsz_payload.extend_from_slice(&0u32.to_be_bytes());
    let stsz = full_box(b"stsz", 0, 0, stsz_payload);
    let stco = full_box(b"stco", 0, 0, 0u32.to_be_bytes().to_vec());
    be_box(b"stbl", concat_boxes(&[stsd, stts, stsc, stsz, stco]))
}

fn descriptor(tag: u8, payload: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(tag);
    let mut len = payload.len();
    let mut len_bytes = Vec::new();
    loop {
        len_bytes.push((len & 0x7f) as u8);
        len >>= 7;
        if len == 0 {
            break;
        }
    }
    for (i, byte) in len_bytes.iter().rev().enumerate() {
        let last = i + 1 == len_bytes.len();
        out.push(if last { *byte } else { *byte | 0x80 });
    }
    out.extend_from_slice(&payload);
    out
}

fn esds_box(config: &[u8], bitrate_bps: u32) -> Vec<u8> {
    let dec_specific = descriptor(0x05, config.to_vec());
    let mut dec_payload = Vec::new();
    dec_payload.push(0x40);
    dec_payload.push(0x15);
    dec_payload.extend_from_slice(&[0, 0, 0]);
    dec_payload.extend_from_slice(&bitrate_bps.to_be_bytes());
    dec_payload.extend_from_slice(&bitrate_bps.to_be_bytes());
    dec_payload.extend_from_slice(&dec_specific);
    let dec_config = descriptor(0x04, dec_payload);
    let sl_config = descriptor(0x06, vec![0x02]);
    let mut es_payload = Vec::new();
    es_payload.extend_from_slice(&0u16.to_be_bytes());
    es_payload.push(0);
    es_payload.extend_from_slice(&dec_config);
    es_payload.extend_from_slice(&sl_config);
    let es = descriptor(0x03, es_payload);
    full_box(b"esds", 0, 0, es)
}

fn video_sample_entry(track: &VideoTrack) -> Vec<u8> {
    let mut entry = Vec::new();
    entry.extend_from_slice(&[0u8; 6]);
    entry.extend_from_slice(&1u16.to_be_bytes());
    entry.extend_from_slice(&[0u8; 16]);
    entry.extend_from_slice(&(track.width as u16).to_be_bytes());
    entry.extend_from_slice(&(track.height as u16).to_be_bytes());
    entry.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    entry.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    entry.extend_from_slice(&0u32.to_be_bytes());
    entry.extend_from_slice(&1u16.to_be_bytes());
    entry.extend_from_slice(&[0u8; 32]);
    entry.extend_from_slice(&0x0018u16.to_be_bytes());
    entry.extend_from_slice(&0xffffu16.to_be_bytes());
    let config_box = match track.codec {
        VideoCodec::Avc => be_box(b"avcC", track.config.clone()),
        VideoCodec::Hevc => be_box(b"hvcC", track.config.clone()),
    };
    entry.extend_from_slice(&config_box);
    match track.codec {
        VideoCodec::Avc => be_box(b"avc1", entry),
        VideoCodec::Hevc => be_box(b"hvc1", entry),
    }
}

fn audio_sample_entry(track: &AudioTrack) -> Vec<u8> {
    let mut entry = Vec::new();
    entry.extend_from_slice(&[0u8; 6]);
    entry.extend_from_slice(&1u16.to_be_bytes());
    entry.extend_from_slice(&[0u8; 8]);
    entry.extend_from_slice(&track.channels.to_be_bytes());
    entry.extend_from_slice(&16u16.to_be_bytes());
    entry.extend_from_slice(&0u16.to_be_bytes());
    entry.extend_from_slice(&0u16.to_be_bytes());
    entry.extend_from_slice(&(track.sample_rate << 16).to_be_bytes());
    entry.extend_from_slice(&esds_box(&track.config, track.bitrate_bps));
    be_box(b"mp4a", entry)
}

fn stsd_box(entry: Vec<u8>) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&1u32.to_be_bytes());
    p.extend_from_slice(&entry);
    full_box(b"stsd", 0, 0, p)
}

fn video_trak_box(track: &VideoTrack) -> Vec<u8> {
    let stsd = stsd_box(video_sample_entry(track));
    let stbl = empty_stbl_boxes(stsd);
    let vmhd = full_box(b"vmhd", 0, 1, vec![0u8; 8]);
    let minf = be_box(b"minf", concat_boxes(&[vmhd, dref_box(), stbl]));
    let mdia = be_box(
        b"mdia",
        concat_boxes(&[
            mdhd_box(VIDEO_TIMESCALE),
            hdlr_box(b"vide", "VideoHandler"),
            minf,
        ]),
    );
    let kids = vec![tkhd_box(track.id, true, track.width, track.height), mdia];
    be_box(b"trak", concat_boxes(&kids))
}

fn audio_trak_box(track: &AudioTrack) -> Vec<u8> {
    let stsd = stsd_box(audio_sample_entry(track));
    let stbl = empty_stbl_boxes(stsd);
    let smhd = full_box(b"smhd", 0, 0, vec![0u8; 4]);
    let minf = be_box(b"minf", concat_boxes(&[smhd, dref_box(), stbl]));
    let mdia = be_box(
        b"mdia",
        concat_boxes(&[
            mdhd_box(AUDIO_TIMESCALE),
            hdlr_box(b"soun", "SoundHandler"),
            minf,
        ]),
    );
    let mut kids = vec![tkhd_box(track.id, false, 0, 0), mdia];
    if let Some(title) = &track.title {
        if !title.is_empty() {
            let name = be_box(b"name", title.as_bytes().to_vec());
            kids.push(be_box(b"udta", name));
        }
    }
    be_box(b"trak", concat_boxes(&kids))
}

fn trex_box(track_id: u32) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&track_id.to_be_bytes());
    p.extend_from_slice(&1u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    p.extend_from_slice(&0u32.to_be_bytes());
    full_box(b"trex", 0, 0, p)
}

impl FragmentedMp4Writer {
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        audio: Vec<AudioTrackConfig>,
    ) -> Result<Self, String> {
        let file = File::create(path)
            .map_err(|e| format!("Cannot create recording {}: {e}", path.display()))?;
        let audio_tracks = audio
            .into_iter()
            .enumerate()
            .map(|(index, track)| AudioTrack {
                id: 2 + index as u32,
                sample_rate: track.sample_rate,
                channels: track.channels,
                frame_length: track.frame_length.max(1),
                bitrate_bps: track.bitrate_bps,
                config: track.config,
                title: track.title,
                decode_time: 0,
                pending: Vec::new(),
            })
            .collect();
        Ok(Self {
            file,
            width,
            height,
            fps: fps.max(1),
            video: None,
            audio: audio_tracks,
            fragment_sequence: 0,
            initialized: false,
        })
    }

    pub fn push_video_flv(&mut self, timestamp_ms: u32, payload: &[u8]) -> Result<(), String> {
        match parse_flv_video(payload)? {
            FineVideo::Sequence { codec, config } => {
                if self.video.is_none() {
                    self.video = Some(VideoTrack {
                        id: 1,
                        width: self.width,
                        height: self.height,
                        codec,
                        config: config.to_vec(),
                        nominal_duration: ((VIDEO_TIMESCALE + self.fps / 2) / self.fps).max(1),
                        base_timestamp_ms: None,
                        last_dts: None,
                        decode_time: 0,
                        pending: Vec::new(),
                    });
                }
                if !self.initialized {
                    self.write_init()?;
                    self.initialized = true;
                }
                Ok(())
            }
            FineVideo::Sample {
                keyframe,
                composition_time_ms,
                data,
            } => {
                if !self.initialized {
                    return Err("video sample before sequence header".to_string());
                }
                if data.is_empty() {
                    return Ok(());
                }
                let (base, duration_default) = {
                    let video = self.video.as_mut().expect("initialized video track");
                    let base = *video.base_timestamp_ms.get_or_insert(timestamp_ms);
                    (base, video.nominal_duration)
                };
                let delta_ms = timestamp_ms.saturating_sub(base);
                let dts = u64::from(delta_ms) * 90;
                let composition_offset = composition_time_ms
                    .checked_mul(90)
                    .ok_or_else(|| "video composition time overflow".to_string())?;
                let flags = if keyframe {
                    VIDEO_SAMPLE_FLAGS_KEY
                } else {
                    VIDEO_SAMPLE_FLAGS_INTER
                };
                self.finalize_last_video_duration(dts);
                if keyframe && self.has_pending() {
                    self.flush_fragment()?;
                }
                let video = self.video.as_mut().expect("initialized video track");
                video.pending.push(PendingSample {
                    data: data.to_vec(),
                    duration: duration_default,
                    composition_offset,
                    flags,
                });
                video.last_dts = Some(dts);
                Ok(())
            }
            FineVideo::Ignore => Ok(()),
        }
    }

    fn finalize_last_video_duration(&mut self, dts: u64) {
        if let Some(video) = self.video.as_mut() {
            if let (Some(last_dts), Some(last_sample)) = (video.last_dts, video.pending.last_mut())
            {
                let delta = dts.saturating_sub(last_dts);
                if delta > 0 {
                    last_sample.duration = delta.min(u32::MAX as u64) as u32;
                }
            }
        }
    }

    pub fn push_audio(&mut self, track_index: usize, frame: &[u8]) -> Result<(), String> {
        if !self.initialized {
            return Err("audio sample before video sequence header".to_string());
        }
        let Some(track) = self.audio.get_mut(track_index) else {
            return Err(format!("audio track index {track_index} out of range"));
        };
        if frame.is_empty() {
            return Ok(());
        }
        let duration = track.frame_length;
        track.pending.push(PendingSample {
            data: frame.to_vec(),
            duration,
            composition_offset: 0,
            flags: AUDIO_SAMPLE_FLAGS,
        });
        Ok(())
    }

    fn has_pending(&self) -> bool {
        self.video
            .as_ref()
            .is_some_and(|video| !video.pending.is_empty())
            || self.audio.iter().any(|track| !track.pending.is_empty())
    }

    fn write_init(&mut self) -> Result<(), String> {
        let video = self
            .video
            .as_ref()
            .ok_or_else(|| "missing video track".to_string())?;
        let brand = match video.codec {
            VideoCodec::Avc => *b"avc1",
            VideoCodec::Hevc => *b"hvc1",
        };
        let mut ftyp_payload = Vec::new();
        ftyp_payload.extend_from_slice(b"isom");
        ftyp_payload.extend_from_slice(&0x200u32.to_be_bytes());
        ftyp_payload.extend_from_slice(b"isom");
        ftyp_payload.extend_from_slice(b"iso5");
        ftyp_payload.extend_from_slice(&brand);
        ftyp_payload.extend_from_slice(b"mp41");
        let ftyp = be_box(b"ftyp", ftyp_payload);

        let mut mvhd_payload = Vec::new();
        mvhd_payload.extend_from_slice(&0u32.to_be_bytes());
        mvhd_payload.extend_from_slice(&0u32.to_be_bytes());
        mvhd_payload.extend_from_slice(&1000u32.to_be_bytes());
        mvhd_payload.extend_from_slice(&0u32.to_be_bytes());
        mvhd_payload.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        mvhd_payload.extend_from_slice(&0x0100u16.to_be_bytes());
        mvhd_payload.extend_from_slice(&[0u8; 10]);
        mvhd_payload.extend_from_slice(&identity_matrix());
        mvhd_payload.extend_from_slice(&[0u8; 24]);
        mvhd_payload.extend_from_slice(&(2 + self.audio.len() as u32).to_be_bytes());
        let mvhd = full_box(b"mvhd", 0, 0, mvhd_payload);

        let mut moov_kids = vec![mvhd, video_trak_box(video)];
        for track in &self.audio {
            moov_kids.push(audio_trak_box(track));
        }
        let mut trex_kids = vec![trex_box(1)];
        for track in &self.audio {
            trex_kids.push(trex_box(track.id));
        }
        moov_kids.push(be_box(b"mvex", concat_boxes(&trex_kids)));
        let moov = be_box(b"moov", concat_boxes(&moov_kids));
        self.file
            .write_all(&ftyp)
            .and_then(|_| self.file.write_all(&moov))
            .map_err(|e| format!("MP4 write failed: {e}"))?;
        Ok(())
    }

    fn flush_fragment(&mut self) -> Result<(), String> {
        if !self.has_pending() {
            return Ok(());
        }
        let mut active_shapes: Vec<(usize, bool, usize)> = Vec::new();
        if let Some(video) = &self.video {
            if !video.pending.is_empty() {
                active_shapes.push((0, true, video.pending.len()));
            }
        }
        for (index, track) in self.audio.iter().enumerate() {
            if !track.pending.is_empty() {
                active_shapes.push((index, false, track.pending.len()));
            }
        }

        let mfhd_size = 16;
        let mut moof_size: u64 = 8 + mfhd_size as u64;
        let mut traf_sizes: Vec<u64> = Vec::new();
        for (index, is_video, count) in &active_shapes {
            let entry_size = if *is_video { 16 } else { 12 };
            let trun_size = 20 + entry_size * *count;
            let traf_size = 8 + 16 + 20 + trun_size;
            let _ = index;
            traf_sizes.push(traf_size as u64);
            moof_size += traf_size as u64;
        }
        let mut mdat_payload_size: u64 = 0;
        for (index, is_video, _) in &active_shapes {
            if *is_video {
                mdat_payload_size += self
                    .video
                    .as_ref()
                    .unwrap()
                    .pending
                    .iter()
                    .map(|s| s.data.len() as u64)
                    .sum::<u64>();
            } else {
                mdat_payload_size += self.audio[*index]
                    .pending
                    .iter()
                    .map(|s| s.data.len() as u64)
                    .sum::<u64>();
            }
        }
        let mdat_size = 8 + mdat_payload_size;
        if moof_size > u32::MAX as u64 || mdat_size > u32::MAX as u64 {
            return Err("MP4 fragment too large".to_string());
        }
        let mfhd = full_box(b"mfhd", 0, 0, self.fragment_sequence.to_be_bytes().to_vec());
        let mut moof_body = Vec::with_capacity(moof_size as usize - 8);
        moof_body.extend_from_slice(&mfhd);
        let mut data_offset = moof_size + 8;
        let mut mdat_data: Vec<u8> = Vec::with_capacity(mdat_payload_size as usize);
        for ((index, is_video, count), _traf_size) in active_shapes.iter().zip(traf_sizes.iter()) {
            let (track_id, tfdt, samples) = if *is_video {
                let video = self.video.as_mut().unwrap();
                let tfdt = video.decode_time;
                let samples = std::mem::take(&mut video.pending);
                let sum_duration: u64 = samples.iter().map(|s| s.duration as u64).sum();
                video.decode_time += sum_duration;
                (video.id, tfdt, samples)
            } else {
                let track = &mut self.audio[*index];
                let tfdt = track.decode_time;
                let samples = std::mem::take(&mut track.pending);
                let sum_duration: u64 = samples.iter().map(|s| s.duration as u64).sum();
                track.decode_time += sum_duration;
                (track.id, tfdt, samples)
            };

            let mut tfhd_payload = Vec::new();
            tfhd_payload.extend_from_slice(&track_id.to_be_bytes());
            let tfhd = full_box(b"tfhd", 0, 0x0002_0000, tfhd_payload);
            let mut tfdt_payload = Vec::new();
            tfdt_payload.extend_from_slice(&tfdt.to_be_bytes());
            let tfdt = full_box(b"tfdt", 1, 0, tfdt_payload);

            let mut trun_payload = Vec::new();
            trun_payload.extend_from_slice(&(*count as u32).to_be_bytes());
            trun_payload.extend_from_slice(&(data_offset as u32).to_be_bytes());
            for sample in &samples {
                trun_payload.extend_from_slice(&sample.duration.to_be_bytes());
                trun_payload.extend_from_slice(&(sample.data.len() as u32).to_be_bytes());
                trun_payload.extend_from_slice(&sample.flags.to_be_bytes());
                if *is_video {
                    trun_payload.extend_from_slice(&sample.composition_offset.to_be_bytes());
                }
                mdat_data.extend_from_slice(&sample.data);
                data_offset += sample.data.len() as u64;
            }
            let trun_flags = if *is_video {
                0x0000_0001 | 0x0000_0100 | 0x0000_0200 | 0x0000_0400 | 0x0000_0800
            } else {
                0x0000_0001 | 0x0000_0100 | 0x0000_0200 | 0x0000_0400
            };
            let trun = full_box(b"trun", 1, trun_flags, trun_payload);
            let traf = be_box(b"traf", concat_boxes(&[tfhd, tfdt, trun]));
            moof_body.extend_from_slice(&traf);
        }
        let moof = be_box(b"moof", moof_body);
        let mut mdat_header = Vec::with_capacity(8);
        mdat_header.extend_from_slice(&(mdat_size as u32).to_be_bytes());
        mdat_header.extend_from_slice(b"mdat");
        self.file
            .write_all(&moof)
            .and_then(|_| self.file.write_all(&mdat_header))
            .and_then(|_| self.file.write_all(&mdat_data))
            .map_err(|e| format!("MP4 write failed: {e}"))?;
        self.fragment_sequence = self.fragment_sequence.wrapping_add(1);
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if self.initialized {
            self.flush_fragment()?;
        }
        self.file
            .flush()
            .map_err(|e| format!("MP4 flush failed: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flv_avc_and_enhanced_hevc_frames() {
        let seq = [0x17, 0x00, 0, 0, 0, 1, 0x42, 0x00, 0x1e];
        match parse_flv_video(&seq).unwrap() {
            FineVideo::Sequence { codec, config } => {
                assert_eq!(codec, VideoCodec::Avc);
                assert_eq!(config, &[1, 0x42, 0x00, 0x1e]);
            }
            _ => panic!("expected AVC sequence header"),
        }
        let sample = [0x17, 0x01, 0x00, 0x00, 0x64, 1, 2, 3];
        match parse_flv_video(&sample).unwrap() {
            FineVideo::Sample {
                keyframe,
                composition_time_ms,
                data,
            } => {
                assert!(keyframe);
                assert_eq!(composition_time_ms, 100);
                assert_eq!(data, &[1, 2, 3]);
            }
            _ => panic!("expected AVC sample"),
        }
        let negative = [0x27, 0x01, 0xff, 0xff, 0x9c, 4, 5];
        match parse_flv_video(&negative).unwrap() {
            FineVideo::Sample {
                keyframe,
                composition_time_ms,
                data,
            } => {
                assert!(!keyframe);
                assert_eq!(composition_time_ms, -100);
                assert_eq!(data, &[4, 5]);
            }
            _ => panic!("expected AVC sample"),
        }
        let avc_end = [0x17, 0x02, 0, 0, 0];
        assert!(matches!(
            parse_flv_video(&avc_end).unwrap(),
            FineVideo::Ignore
        ));

        let hevc_seq = [0x90, b'h', b'v', b'c', b'1', 1, 4, 8, 0, 0, 0, 0];
        match parse_flv_video(&hevc_seq).unwrap() {
            FineVideo::Sequence { codec, config } => {
                assert_eq!(codec, VideoCodec::Hevc);
                assert_eq!(config, &[1, 4, 8, 0, 0, 0, 0]);
            }
            _ => panic!("expected HEVC sequence header"),
        }
        let hevc_x = [0x93, b'h', b'v', b'c', b'1', 0, 0, 0, 9, 1];
        match parse_flv_video(&hevc_x).unwrap() {
            FineVideo::Sample {
                keyframe,
                composition_time_ms,
                data,
            } => {
                assert!(keyframe);
                assert_eq!(composition_time_ms, 0);
                assert_eq!(data, &[0, 0, 0, 9, 1]);
            }
            _ => panic!("expected HEVC sample"),
        }
        let hevc_cts = [0x91, b'h', b'v', b'c', b'1', 0x00, 0x00, 0x32, 5, 6];
        match parse_flv_video(&hevc_cts).unwrap() {
            FineVideo::Sample {
                composition_time_ms,
                data,
                ..
            } => {
                assert_eq!(composition_time_ms, 50);
                assert_eq!(data, &[5, 6]);
            }
            _ => panic!("expected HEVC sample"),
        }
        let hevc_metadata = [0xd4, b'h', b'v', b'c', b'1', 1, 2];
        assert!(matches!(
            parse_flv_video(&hevc_metadata).unwrap(),
            FineVideo::Ignore
        ));
    }

    #[test]
    fn descriptor_length_encodes_multi_byte_lengths() {
        let desc = descriptor(0x03, vec![0u8; 200]);
        assert_eq!(desc[0], 0x03);
        assert_eq!(&desc[1..3], &[0x81, 0x48]);
        assert_eq!(desc.len(), 3 + 200);
    }
}
