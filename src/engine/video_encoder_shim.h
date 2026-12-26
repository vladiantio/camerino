#ifndef CAMERINO_VIDEO_ENCODER_SHIM_H
#define CAMERINO_VIDEO_ENCODER_SHIM_H

#include <stddef.h>
#include <stdint.h>

enum {
    CAM_VIDEO_CODEC_H264 = 0,
    CAM_VIDEO_CODEC_HEVC = 1,
};

enum {
    CAM_VIDEO_BACKEND_NVENC = 0,
    CAM_VIDEO_BACKEND_X264 = 1,
};

enum {
    CAM_PRESET_P1 = 0,
    CAM_PRESET_P2 = 1,
    CAM_PRESET_P3 = 2,
    CAM_PRESET_P4 = 3,
    CAM_PRESET_P5 = 4,
    CAM_PRESET_P6 = 5,
    CAM_PRESET_P7 = 6,
    CAM_PRESET_ULTRAFAST = 7,
    CAM_PRESET_SUPERFAST = 8,
    CAM_PRESET_VERYFAST = 9,
    CAM_PRESET_FASTER = 10,
    CAM_PRESET_FAST = 11,
    CAM_PRESET_MEDIUM = 12,
    CAM_PRESET_SLOW = 13,
    CAM_PRESET_SLOWER = 14,
    CAM_PRESET_VERYSLOW = 15,
    CAM_PRESET_PLACEBO = 16,
};

enum {
    CAM_TUNE_NONE = 0,
    CAM_TUNE_HQ = 1,
    CAM_TUNE_UHQ = 2,
    CAM_TUNE_LL = 3,
    CAM_TUNE_ULL = 4,
    CAM_TUNE_LOSSLESS = 5,
    CAM_TUNE_FILM = 6,
    CAM_TUNE_ANIMATION = 7,
    CAM_TUNE_GRAIN = 8,
    CAM_TUNE_STILLIMAGE = 9,
    CAM_TUNE_PSNR = 10,
    CAM_TUNE_SSIM = 11,
    CAM_TUNE_FASTDECODE = 12,
    CAM_TUNE_ZEROLATENCY = 13,
};

enum {
    CAM_PROFILE_AUTO = 0,
    CAM_PROFILE_BASELINE = 1,
    CAM_PROFILE_MAIN = 2,
    CAM_PROFILE_HIGH = 3,
};

enum {
    CAM_MULTIPASS_DISABLED = 0,
    CAM_MULTIPASS_QRES = 1,
    CAM_MULTIPASS_FULLRES = 2,
};

enum {
    CAM_AQ_OFF = 0,
    CAM_AQ_SPATIAL = 1,
    CAM_AQ_TEMPORAL = 2,
    CAM_AQ_SPATIAL_TEMPORAL = 3,
    CAM_AQ_FAST = 4,
    CAM_AQ_AUTO_VARIANCE = 5,
    CAM_AQ_DARK_BIAS = 6,
};

enum {
    CAM_COLOR_SPACE_BT709 = 0,
    CAM_COLOR_SPACE_BT601 = 1,
};

enum {
    CAM_COLOR_RANGE_LIMITED = 0,
    CAM_COLOR_RANGE_FULL = 1,
};

typedef struct {
    int backend;
    int codec;
    int width;
    int height;
    int fps;
    int bitrate_kbps;
    int cq;
    int keyframe_seconds;
    int preset;
    int tune;
    int profile;
    int b_frames;
    int multipass;
    int lookahead;
    int aq;
    int x264_threads;
    int color_space;
    int color_range;
} CamVideoConfig;

typedef struct {
    uint8_t *data;
    size_t size;
    int64_t pts_index;
    int64_t dts_index;
    int keyframe;
} CamVideoPacket;

typedef struct CamVideoEncoder CamVideoEncoder;

CamVideoEncoder *cam_video_encoder_create(const CamVideoConfig *cfg, char *err, size_t err_len);
void cam_video_encoder_destroy(CamVideoEncoder *enc);
int cam_video_encoder_headers(CamVideoEncoder *enc, uint8_t *buf, size_t cap, size_t *out_len,
                              char *err, size_t err_len);
int cam_video_encoder_encode(CamVideoEncoder *enc, const uint8_t *frame, int64_t frame_index,
                             char *err, size_t err_len);
int cam_video_encoder_flush(CamVideoEncoder *enc, char *err, size_t err_len);
int cam_video_encoder_next_packet(CamVideoEncoder *enc, CamVideoPacket *out);
void cam_video_encoder_free_packet(CamVideoPacket *pkt);

#endif
