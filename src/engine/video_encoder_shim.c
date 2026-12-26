#include "video_encoder_shim.h"

#include <ffnvcodec/nvEncodeAPI.h>
#include <x264.h>

static uint32_t g_nvenc_api_version = 0;
static const uint32_t g_header_nvenc_version =
    (uint32_t)NVENCAPI_MAJOR_VERSION | ((uint32_t)NVENCAPI_MINOR_VERSION << 24);
static uint32_t cam_nvenc_api_version(void) { return g_nvenc_api_version; }
#undef NVENCAPI_VERSION
#define NVENCAPI_VERSION cam_nvenc_api_version()

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* Minimal CUDA driver API declarations; the functions are resolved from
 * libcuda at link time. */
typedef int CUresult;
typedef int CUdevice;
typedef void *CUcontext;
typedef uint64_t CUdeviceptr;

extern CUresult cuInit(unsigned int flags);
extern CUresult cuDeviceGet(CUdevice *device, int ordinal);
extern CUresult cuCtxCreate_v2(CUcontext *pctx, unsigned int flags, CUdevice dev);
extern CUresult cuCtxDestroy_v2(CUcontext ctx);
extern CUresult cuCtxSetCurrent(CUcontext ctx);
extern CUresult cuMemAlloc_v2(CUdeviceptr *dptr, size_t bytesize);
extern CUresult cuMemFree_v2(CUdeviceptr dptr);
extern CUresult cuMemcpyHtoD_v2(CUdeviceptr dst_device, const void *src_host, size_t byte_count);

typedef struct PacketNode {
    CamVideoPacket packet;
    struct PacketNode *next;
} PacketNode;

struct CamVideoEncoder {
    int codec;
    int width;
    int height;
    int fps;
    int bitrate_kbps;
    int gop;
    int b_frames;
    size_t frame_size;

    PacketNode *head;
    PacketNode *tail;

    uint8_t *headers;
    size_t headers_size;

    /* x264 state */
    x264_t *x264;
    x264_picture_t x264_pic_in;
    int x264_pic_allocated;
    int64_t x264_out_index;

    /* NVENC state */
    NV_ENCODE_API_FUNCTION_LIST fn;
    int fn_ready;
    void *nv;
    CUcontext cu_ctx;
    CUdevice cu_dev;
    int cu_context_ready;
    NV_ENC_REGISTERED_PTR *in_reg;
    NV_ENC_INPUT_PTR *in_map;
    CUdeviceptr *in_dev;
    int in_count;
    int64_t nvenc_submitted;
    NV_ENC_OUTPUT_PTR *out_bufs;
    int *out_free;
    int out_free_count;
    int out_count;
    int *pending_slots;
    int pending_head;
    int pending_tail;
    int pending_count;
    int64_t nvenc_out_index;
    int nv_flushed;
    int nv_initialized;
};

static void set_error(char *err, size_t err_len, const char *fmt, ...) {
    if (!err || err_len == 0) {
        return;
    }
    va_list args;
    va_start(args, fmt);
    vsnprintf(err, err_len, fmt, args);
    va_end(args);
}

static int queue_packet(CamVideoEncoder *enc, const uint8_t *data, size_t size, int64_t pts_index,
                        int64_t dts_index, int keyframe) {
    if (size == 0) {
        return 0;
    }
    PacketNode *node = (PacketNode *)calloc(1, sizeof(PacketNode));
    if (!node) {
        return -1;
    }
    uint8_t *copy = (uint8_t *)malloc(size);
    if (!copy) {
        free(node);
        return -1;
    }
    memcpy(copy, data, size);
    node->packet.data = copy;
    node->packet.size = size;
    node->packet.pts_index = pts_index;
    node->packet.dts_index = dts_index;
    node->packet.keyframe = keyframe;
    if (enc->tail) {
        enc->tail->next = node;
    } else {
        enc->head = node;
    }
    enc->tail = node;
    return 0;
}

static const char *x264_preset_name(int preset) {
    switch (preset) {
        case CAM_PRESET_ULTRAFAST: return "ultrafast";
        case CAM_PRESET_SUPERFAST: return "superfast";
        case CAM_PRESET_VERYFAST: return "veryfast";
        case CAM_PRESET_FASTER: return "faster";
        case CAM_PRESET_FAST: return "fast";
        case CAM_PRESET_MEDIUM: return "medium";
        case CAM_PRESET_SLOW: return "slow";
        case CAM_PRESET_SLOWER: return "slower";
        case CAM_PRESET_VERYSLOW: return "veryslow";
        case CAM_PRESET_PLACEBO: return "placebo";
        default: return NULL;
    }
}

static const char *x264_tune_name(int tune) {
    switch (tune) {
        case CAM_TUNE_NONE: return NULL;
        case CAM_TUNE_FILM: return "film";
        case CAM_TUNE_ANIMATION: return "animation";
        case CAM_TUNE_GRAIN: return "grain";
        case CAM_TUNE_STILLIMAGE: return "stillimage";
        case CAM_TUNE_PSNR: return "psnr";
        case CAM_TUNE_SSIM: return "ssim";
        case CAM_TUNE_FASTDECODE: return "fastdecode";
        case CAM_TUNE_ZEROLATENCY: return "zerolatency";
        default: return NULL;
    }
}

static int x264_create(CamVideoEncoder *enc, const CamVideoConfig *cfg, char *err, size_t err_len) {
    int gop = cfg->fps * cfg->keyframe_seconds;
    const char *preset = x264_preset_name(cfg->preset);
    if (!preset) {
        set_error(err, err_len, "invalid x264 preset");
        return -1;
    }
    x264_param_t param;
    const char *tune = x264_tune_name(cfg->tune);
    if (x264_param_default_preset(&param, preset, tune) < 0) {
        set_error(err, err_len, "x264 rejected preset/tune");
        return -1;
    }
    param.i_width = cfg->width;
    param.i_height = cfg->height;
    param.i_csp = X264_CSP_I420;
    param.i_log_level = X264_LOG_ERROR;
    param.b_annexb = 1;
    param.b_repeat_headers = 0;
    param.b_aud = 0;
    param.i_fps_num = (uint32_t)cfg->fps;
    param.i_fps_den = 1;
    param.b_vfr_input = 1;
    param.i_timebase_num = 1;
    param.i_timebase_den = (uint32_t)cfg->fps;
    param.i_keyint_max = gop;
    param.i_bframe = cfg->b_frames;
    if (cfg->cq >= 0) {
        param.rc.i_rc_method = X264_RC_CRF;
        param.rc.f_rf_constant = (float)cfg->cq;
        param.rc.i_bitrate = 0;
        param.rc.i_vbv_max_bitrate = 0;
        param.rc.i_vbv_buffer_size = 0;
    } else {
        param.rc.i_rc_method = X264_RC_ABR;
        param.rc.i_bitrate = cfg->bitrate_kbps;
        param.rc.i_vbv_max_bitrate = cfg->bitrate_kbps;
        param.rc.i_vbv_buffer_size = cfg->bitrate_kbps * 2;
    }
    switch (cfg->aq) {
        case CAM_AQ_OFF: param.rc.i_aq_mode = 0; break;
        case CAM_AQ_FAST: param.rc.i_aq_mode = 1; break;
        case CAM_AQ_AUTO_VARIANCE: param.rc.i_aq_mode = 2; break;
        case CAM_AQ_DARK_BIAS: param.rc.i_aq_mode = 3; break;
        default: param.rc.i_aq_mode = 1; break;
    }
    if (cfg->lookahead >= 0) {
        param.rc.i_lookahead = cfg->lookahead;
    }
    if (cfg->x264_threads > 0) {
        param.i_threads = cfg->x264_threads;
    }
    int bt709 = cfg->color_space == CAM_COLOR_SPACE_BT709;
    param.vui.i_colorprim = bt709 ? 1 : 6;
    param.vui.i_transfer = bt709 ? 1 : 6;
    param.vui.i_colmatrix = bt709 ? 1 : 6;
    param.vui.b_fullrange = cfg->color_range == CAM_COLOR_RANGE_FULL ? 1 : 0;
    const char *profile = NULL;
    switch (cfg->profile) {
        case CAM_PROFILE_BASELINE: profile = "baseline"; break;
        case CAM_PROFILE_MAIN: profile = "main"; break;
        case CAM_PROFILE_HIGH: profile = "high"; break;
        default: break;
    }
    if (profile) {
        if (x264_param_apply_profile(&param, profile) < 0) {
            set_error(err, err_len, "x264 rejected profile %s", profile);
            return -1;
        }
    }
    enc->x264 = x264_encoder_open(&param);
    if (!enc->x264) {
        set_error(err, err_len, "x264_encoder_open failed");
        return -1;
    }
    if (x264_picture_alloc(&enc->x264_pic_in, X264_CSP_I420, cfg->width, cfg->height) < 0) {
        set_error(err, err_len, "x264 picture allocation failed");
        return -1;
    }
    enc->x264_pic_allocated = 1;
    x264_nal_t *nals = NULL;
    int nal_count = 0;
    int header_size = x264_encoder_headers(enc->x264, &nals, &nal_count);
    if (header_size > 0 && nal_count > 0) {
        size_t total = 0;
        for (int i = 0; i < nal_count; i++) {
            total += (size_t)nals[i].i_payload;
        }
        enc->headers = (uint8_t *)malloc(total);
        if (!enc->headers) {
            set_error(err, err_len, "out of memory copying x264 headers");
            return -1;
        }
        size_t offset = 0;
        for (int i = 0; i < nal_count; i++) {
            memcpy(enc->headers + offset, nals[i].p_payload, (size_t)nals[i].i_payload);
            offset += (size_t)nals[i].i_payload;
        }
        enc->headers_size = total;
    } else {
        set_error(err, err_len, "x264 did not produce sequence headers");
        return -1;
    }
    return 0;
}

static int x264_queue_output(CamVideoEncoder *enc, x264_nal_t *nals, int nal_count,
                             x264_picture_t *pic_out) {
    if (nal_count <= 0) {
        return 0;
    }
    size_t total = 0;
    for (int i = 0; i < nal_count; i++) {
        total += (size_t)nals[i].i_payload;
    }
    uint8_t *buffer = (uint8_t *)malloc(total);
    if (!buffer) {
        return -1;
    }
    size_t offset = 0;
    for (int i = 0; i < nal_count; i++) {
        memcpy(buffer + offset, nals[i].p_payload, (size_t)nals[i].i_payload);
        offset += (size_t)nals[i].i_payload;
    }
    int result = queue_packet(enc, buffer, total, pic_out->i_pts, enc->x264_out_index++,
                              pic_out->b_keyframe != 0);
    free(buffer);
    return result;
}

static int x264_encode(CamVideoEncoder *enc, const uint8_t *frame, int64_t frame_index, char *err,
                       size_t err_len) {
    x264_picture_t *pic_in = &enc->x264_pic_in;
    const uint8_t *y_plane = frame;
    const uint8_t *u_plane = frame + (size_t)enc->width * (size_t)enc->height;
    const uint8_t *v_plane = u_plane + (size_t)(enc->width / 2) * (size_t)(enc->height / 2);
    for (int row = 0; row < enc->height; row++) {
        memcpy(pic_in->img.plane[0] + (size_t)row * (size_t)pic_in->img.i_stride[0],
               y_plane + (size_t)row * (size_t)enc->width, (size_t)enc->width);
    }
    for (int row = 0; row < enc->height / 2; row++) {
        memcpy(pic_in->img.plane[1] + (size_t)row * (size_t)pic_in->img.i_stride[1],
               u_plane + (size_t)row * (size_t)(enc->width / 2), (size_t)(enc->width / 2));
        memcpy(pic_in->img.plane[2] + (size_t)row * (size_t)pic_in->img.i_stride[2],
               v_plane + (size_t)row * (size_t)(enc->width / 2), (size_t)(enc->width / 2));
    }
    pic_in->i_pts = frame_index;
    pic_in->i_type = X264_TYPE_AUTO;
    x264_nal_t *nals = NULL;
    int nal_count = 0;
    x264_picture_t pic_out;
    memset(&pic_out, 0, sizeof(pic_out));
    int frame_size = x264_encoder_encode(enc->x264, &nals, &nal_count, pic_in, &pic_out);
    if (frame_size < 0) {
        set_error(err, err_len, "x264_encoder_encode failed: %d", frame_size);
        return -1;
    }
    if (frame_size > 0 && x264_queue_output(enc, nals, nal_count, &pic_out) < 0) {
        set_error(err, err_len, "out of memory queueing x264 packet");
        return -1;
    }
    return 0;
}

static int x264_flush(CamVideoEncoder *enc, char *err, size_t err_len) {
    while (x264_encoder_delayed_frames(enc->x264) > 0) {
        x264_nal_t *nals = NULL;
        int nal_count = 0;
        x264_picture_t pic_out;
        memset(&pic_out, 0, sizeof(pic_out));
        int frame_size = x264_encoder_encode(enc->x264, &nals, &nal_count, NULL, &pic_out);
        if (frame_size < 0) {
            set_error(err, err_len, "x264 flush failed: %d", frame_size);
            return -1;
        }
        if (frame_size > 0 && x264_queue_output(enc, nals, nal_count, &pic_out) < 0) {
            set_error(err, err_len, "out of memory queueing x264 flush packet");
            return -1;
        }
    }
    return 0;
}

static const char *nv_status_text(NVENCSTATUS status) {
    switch (status) {
        case NV_ENC_SUCCESS: return "success";
        case NV_ENC_ERR_NO_ENCODE_DEVICE: return "no encode device";
        case NV_ENC_ERR_UNSUPPORTED_DEVICE: return "unsupported device";
        case NV_ENC_ERR_INVALID_ENCODERDEVICE: return "invalid encoder device";
        case NV_ENC_ERR_INVALID_DEVICE: return "invalid device";
        case NV_ENC_ERR_DEVICE_NOT_EXIST: return "device not exist";
        case NV_ENC_ERR_INVALID_PTR: return "invalid pointer";
        case NV_ENC_ERR_INVALID_EVENT: return "invalid event";
        case NV_ENC_ERR_INVALID_PARAM: return "invalid parameter";
        case NV_ENC_ERR_INVALID_CALL: return "invalid call";
        case NV_ENC_ERR_OUT_OF_MEMORY: return "out of memory";
        case NV_ENC_ERR_ENCODER_NOT_INITIALIZED: return "encoder not initialized";
        case NV_ENC_ERR_UNSUPPORTED_PARAM: return "unsupported parameter";
        case NV_ENC_ERR_LOCK_BUSY: return "lock busy";
        case NV_ENC_ERR_NOT_ENOUGH_BUFFER: return "not enough buffer";
        case NV_ENC_ERR_INVALID_VERSION: return "invalid version";
        case NV_ENC_ERR_MAP_FAILED: return "map failed";
        case NV_ENC_ERR_NEED_MORE_INPUT: return "need more input";
        case NV_ENC_ERR_ENCODER_BUSY: return "encoder busy";
        case NV_ENC_ERR_EVENT_NOT_REGISTERD: return "event not registered";
        case NV_ENC_ERR_GENERIC: return "generic error";
        case NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY: return "incompatible client key";
        case NV_ENC_ERR_UNIMPLEMENTED: return "unimplemented";
        case NV_ENC_ERR_RESOURCE_REGISTER_FAILED: return "resource register failed";
        case NV_ENC_ERR_RESOURCE_NOT_REGISTERED: return "resource not registered";
        case NV_ENC_ERR_RESOURCE_NOT_MAPPED: return "resource not mapped";
        default: return "unknown error";
    }
}

static const GUID *nvenc_preset_guid(int preset) {
    switch (preset) {
        case CAM_PRESET_P1: return &NV_ENC_PRESET_P1_GUID;
        case CAM_PRESET_P2: return &NV_ENC_PRESET_P2_GUID;
        case CAM_PRESET_P3: return &NV_ENC_PRESET_P3_GUID;
        case CAM_PRESET_P4: return &NV_ENC_PRESET_P4_GUID;
        case CAM_PRESET_P5: return &NV_ENC_PRESET_P5_GUID;
        case CAM_PRESET_P6: return &NV_ENC_PRESET_P6_GUID;
        case CAM_PRESET_P7: return &NV_ENC_PRESET_P7_GUID;
        default: return NULL;
    }
}

static NV_ENC_TUNING_INFO nvenc_tuning_info(int tune) {
    switch (tune) {
        case CAM_TUNE_UHQ: return NV_ENC_TUNING_INFO_ULTRA_HIGH_QUALITY;
        case CAM_TUNE_LL: return NV_ENC_TUNING_INFO_LOW_LATENCY;
        case CAM_TUNE_ULL: return NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
        case CAM_TUNE_LOSSLESS: return NV_ENC_TUNING_INFO_LOSSLESS;
        case CAM_TUNE_HQ:
        case CAM_TUNE_NONE:
        default: return NV_ENC_TUNING_INFO_HIGH_QUALITY;
    }
}

static int nv_drain_outputs(CamVideoEncoder *enc, int block, char *err, size_t err_len) {
    while (enc->pending_count > 0) {
        int slot = enc->pending_slots[enc->pending_head];
        NV_ENC_LOCK_BITSTREAM lock;
        memset(&lock, 0, sizeof(lock));
        lock.version = NV_ENC_LOCK_BITSTREAM_VER;
        lock.outputBitstream = enc->out_bufs[slot];
        lock.doNotWait = block ? 0 : 1;
        NVENCSTATUS status = enc->fn.nvEncLockBitstream(enc->nv, &lock);
        if (status == NV_ENC_ERR_LOCK_BUSY || status == NV_ENC_ERR_ENCODER_BUSY) {
            if (!block) {
                break;
            }
            usleep(500);
            continue;
        }
        if (status != NV_ENC_SUCCESS) {
            set_error(err, err_len, "NvEncLockBitstream failed: %s (%d)",
                      nv_status_text(status), (int)status);
            return -1;
        }
        if (lock.bitstreamSizeInBytes == 0 || !lock.bitstreamBufferPtr) {
            enc->fn.nvEncUnlockBitstream(enc->nv, enc->out_bufs[slot]);
            if (!block) {
                break;
            }
            usleep(500);
            continue;
        }
        if (lock.bitstreamSizeInBytes > 0 && lock.bitstreamBufferPtr) {
            int keyframe = (lock.pictureType == NV_ENC_PIC_TYPE_IDR ||
                            lock.pictureType == NV_ENC_PIC_TYPE_I);
            if (queue_packet(enc, (const uint8_t *)lock.bitstreamBufferPtr,
                             (size_t)lock.bitstreamSizeInBytes, (int64_t)lock.outputTimeStamp,
                             enc->nvenc_out_index++, keyframe) < 0) {
                enc->fn.nvEncUnlockBitstream(enc->nv, enc->out_bufs[slot]);
                set_error(err, err_len, "out of memory queueing NVENC packet");
                return -1;
            }
        }
        enc->fn.nvEncUnlockBitstream(enc->nv, enc->out_bufs[slot]);
        enc->out_free[enc->out_free_count++] = slot;
        enc->pending_head = (enc->pending_head + 1) % enc->out_count;
        enc->pending_count--;
    }
    return 0;
}

static void nvenc_setup_vui(NV_ENC_CONFIG_H264_VUI_PARAMETERS *vui, const CamVideoConfig *cfg) {
    memset(vui, 0, sizeof(*vui));
    int bt709 = cfg->color_space == CAM_COLOR_SPACE_BT709;
    vui->videoSignalTypePresentFlag = 1;
    vui->videoFormat = NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
    vui->videoFullRangeFlag = cfg->color_range == CAM_COLOR_RANGE_FULL ? 1 : 0;
    vui->colourDescriptionPresentFlag = 1;
    vui->colourPrimaries = bt709 ? NV_ENC_VUI_COLOR_PRIMARIES_BT709
                                 : NV_ENC_VUI_COLOR_PRIMARIES_SMPTE170M;
    vui->transferCharacteristics = bt709 ? NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709
                                         : NV_ENC_VUI_TRANSFER_CHARACTERISTIC_SMPTE170M;
    vui->colourMatrix =
        bt709 ? NV_ENC_VUI_MATRIX_COEFFS_BT709 : NV_ENC_VUI_MATRIX_COEFFS_SMPTE170M;
}

static void nvenc_cleanup(CamVideoEncoder *enc) {
    if (enc->nv) {
        if (!enc->nv_flushed && enc->nv_initialized) {
            NV_ENC_PIC_PARAMS eos;
            memset(&eos, 0, sizeof(eos));
            eos.version = NV_ENC_PIC_PARAMS_VER;
            eos.encodePicFlags = NV_ENC_PIC_FLAG_EOS;
            eos.bufferFmt = NV_ENC_BUFFER_FORMAT_NV12;
            eos.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
            enc->fn.nvEncEncodePicture(enc->nv, &eos);
            nv_drain_outputs(enc, 1, NULL, 0);
            enc->nv_flushed = 1;
        }
        if (enc->out_bufs) {
            for (int i = 0; i < enc->out_count; i++) {
                if (enc->out_bufs[i]) {
                    enc->fn.nvEncDestroyBitstreamBuffer(enc->nv, enc->out_bufs[i]);
                }
            }
        }
        if (enc->in_reg) {
            for (int i = 0; i < enc->in_count; i++) {
                if (enc->in_map && enc->in_map[i]) {
                    enc->fn.nvEncUnmapInputResource(enc->nv, enc->in_map[i]);
                }
                if (enc->in_reg[i]) {
                    enc->fn.nvEncUnregisterResource(enc->nv, enc->in_reg[i]);
                }
            }
        }
        if (enc->in_dev) {
            for (int i = 0; i < enc->in_count; i++) {
                if (enc->in_dev[i]) {
                    cuMemFree_v2(enc->in_dev[i]);
                }
            }
        }
        enc->fn.nvEncDestroyEncoder(enc->nv);
        enc->nv = NULL;
    }
    free(enc->in_reg);
    free(enc->in_map);
    free(enc->in_dev);
    free(enc->out_bufs);
    free(enc->out_free);
    free(enc->pending_slots);
    enc->in_reg = NULL;
    enc->in_map = NULL;
    enc->in_dev = NULL;
    enc->out_bufs = NULL;
    enc->out_free = NULL;
    enc->pending_slots = NULL;
    enc->in_count = 0;
    enc->out_count = 0;
    enc->out_free_count = 0;
    enc->pending_count = 0;
    if (enc->cu_context_ready) {
        cuCtxDestroy_v2(enc->cu_ctx);
        enc->cu_ctx = NULL;
        enc->cu_context_ready = 0;
    }
}

static void nvenc_log_last_error(CamVideoEncoder *enc, char *err, size_t err_len,
                                 const char *prefix) {
    const char *detail = NULL;
    if (enc->fn_ready && enc->nv) {
        detail = enc->fn.nvEncGetLastErrorString(enc->nv);
    }
    if (detail && detail[0]) {
        set_error(err, err_len, "%s: %s", prefix, detail);
    } else {
        set_error(err, err_len, "%s", prefix);
    }
}

static int nvenc_create(CamVideoEncoder *enc, const CamVideoConfig *cfg, char *err, size_t err_len) {
    int gop = cfg->fps * cfg->keyframe_seconds;
    if (cfg->codec != CAM_VIDEO_CODEC_H264 && cfg->codec != CAM_VIDEO_CODEC_HEVC) {
        set_error(err, err_len, "unsupported NVENC codec");
        return -1;
    }
    const GUID *preset = nvenc_preset_guid(cfg->preset);
    if (!preset) {
        set_error(err, err_len, "invalid NVENC preset");
        return -1;
    }
    uint32_t max_supported = 0;
    uint32_t header_version = g_header_nvenc_version;
    if (NvEncodeAPIGetMaxSupportedVersion(&max_supported) != NV_ENC_SUCCESS) {
        set_error(err, err_len, "NvEncodeAPIGetMaxSupportedVersion failed");
        return -1;
    }
    uint32_t driver_version = (max_supported >> 4) | ((max_supported & 0x0fu) << 24);
    if (driver_version < header_version) {
        set_error(err, err_len, "installed NVIDIA driver NVENC API is older than required");
        return -1;
    }
    g_nvenc_api_version = header_version;
    memset(&enc->fn, 0, sizeof(enc->fn));
    enc->fn.version = NV_ENCODE_API_FUNCTION_LIST_VER;
    NVENCSTATUS status = NvEncodeAPICreateInstance(&enc->fn);
    if (status != NV_ENC_SUCCESS) {
        set_error(err, err_len, "NvEncodeAPICreateInstance failed: %s (%d)",
                  nv_status_text(status), (int)status);
        return -1;
    }
    enc->fn_ready = 1;
    if (cuInit(0) != 0) {
        set_error(err, err_len, "CUDA driver initialization failed");
        return -1;
    }
    if (cuDeviceGet(&enc->cu_dev, 0) != 0) {
        set_error(err, err_len, "no CUDA device available");
        return -1;
    }
    if (cuCtxCreate_v2(&enc->cu_ctx, 0, enc->cu_dev) != 0) {
        set_error(err, err_len, "CUDA context creation failed");
        return -1;
    }
    enc->cu_context_ready = 1;
    if (cuCtxSetCurrent(enc->cu_ctx) != 0) {
        set_error(err, err_len, "CUDA context activation failed");
        return -1;
    }
    NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS open;
    memset(&open, 0, sizeof(open));
    open.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
    open.deviceType = NV_ENC_DEVICE_TYPE_CUDA;
    open.device = enc->cu_ctx;
    open.apiVersion = NVENCAPI_VERSION;
    status = enc->fn.nvEncOpenEncodeSessionEx(&open, &enc->nv);
    if (status != NV_ENC_SUCCESS) {
        set_error(err, err_len, "nvEncOpenEncodeSessionEx failed: %s (%d)", nv_status_text(status),
                  (int)status);
        return -1;
    }
    const GUID *codec_guid =
        cfg->codec == CAM_VIDEO_CODEC_HEVC ? &NV_ENC_CODEC_HEVC_GUID : &NV_ENC_CODEC_H264_GUID;
    NV_ENC_TUNING_INFO tuning = nvenc_tuning_info(cfg->tune);
    NV_ENC_PRESET_CONFIG preset_config;
    memset(&preset_config, 0, sizeof(preset_config));
    preset_config.version = NV_ENC_PRESET_CONFIG_VER;
    preset_config.presetCfg.version = NV_ENC_CONFIG_VER;
    status = enc->fn.nvEncGetEncodePresetConfigEx(enc->nv, *codec_guid, *preset, tuning,
                                                  &preset_config);
    if (status != NV_ENC_SUCCESS) {
        nvenc_log_last_error(enc, err, err_len, "nvEncGetEncodePresetConfigEx failed");
        return -1;
    }
    NV_ENC_CONFIG config = preset_config.presetCfg;
    config.version = NV_ENC_CONFIG_VER;
    switch (cfg->profile) {
        case CAM_PROFILE_BASELINE:
            if (cfg->codec == CAM_VIDEO_CODEC_H264) {
                config.profileGUID = NV_ENC_H264_PROFILE_BASELINE_GUID;
            }
            break;
        case CAM_PROFILE_MAIN:
            if (cfg->codec == CAM_VIDEO_CODEC_H264) {
                config.profileGUID = NV_ENC_H264_PROFILE_MAIN_GUID;
            } else {
                config.profileGUID = NV_ENC_HEVC_PROFILE_MAIN_GUID;
            }
            break;
        case CAM_PROFILE_HIGH:
            if (cfg->codec == CAM_VIDEO_CODEC_H264) {
                config.profileGUID = NV_ENC_H264_PROFILE_HIGH_GUID;
            }
            break;
        default:
            config.profileGUID = NV_ENC_CODEC_PROFILE_AUTOSELECT_GUID;
            break;
    }
    config.gopLength = (uint32_t)gop;
    config.frameIntervalP = cfg->b_frames + 1;
    config.rcParams.version = NV_ENC_RC_PARAMS_VER;
    if (cfg->cq >= 0) {
        config.rcParams.rateControlMode = NV_ENC_PARAMS_RC_VBR;
        config.rcParams.averageBitRate = 0;
        config.rcParams.maxBitRate = 0;
        config.rcParams.vbvBufferSize = 0;
        config.rcParams.targetQuality = (uint8_t)cfg->cq;
        config.rcParams.targetQualityLSB = 0;
    } else {
        uint32_t bitrate_bps = (uint32_t)cfg->bitrate_kbps * 1000u;
        config.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
        config.rcParams.averageBitRate = bitrate_bps;
        config.rcParams.maxBitRate = bitrate_bps;
        config.rcParams.vbvBufferSize = bitrate_bps * 2u;
    }
    switch (cfg->multipass) {
        case CAM_MULTIPASS_QRES:
            config.rcParams.multiPass = NV_ENC_TWO_PASS_QUARTER_RESOLUTION;
            break;
        case CAM_MULTIPASS_FULLRES:
            config.rcParams.multiPass = NV_ENC_TWO_PASS_FULL_RESOLUTION;
            break;
        default:
            config.rcParams.multiPass = NV_ENC_MULTI_PASS_DISABLED;
            break;
    }
    config.rcParams.enableLookahead = cfg->lookahead > 0 ? 1 : 0;
    if (cfg->lookahead > 0) {
        int max_depth = 31 - cfg->b_frames;
        if (max_depth < 1) {
            max_depth = 1;
        }
        int depth = cfg->lookahead > max_depth ? max_depth : cfg->lookahead;
        config.rcParams.lookaheadDepth = (uint16_t)depth;
    }
    config.rcParams.enableAQ =
        (cfg->aq == CAM_AQ_SPATIAL || cfg->aq == CAM_AQ_SPATIAL_TEMPORAL) ? 1 : 0;
    config.rcParams.enableTemporalAQ =
        (cfg->aq == CAM_AQ_TEMPORAL || cfg->aq == CAM_AQ_SPATIAL_TEMPORAL) ? 1 : 0;
    NV_ENC_CONFIG_H264_VUI_PARAMETERS vui;
    nvenc_setup_vui(&vui, cfg);
    if (cfg->codec == CAM_VIDEO_CODEC_HEVC) {
        config.encodeCodecConfig.hevcConfig.repeatSPSPPS = 0;
        config.encodeCodecConfig.hevcConfig.disableSPSPPS = 0;
        config.encodeCodecConfig.hevcConfig.outputAUD = 0;
        config.encodeCodecConfig.hevcConfig.idrPeriod = (uint32_t)gop;
        config.encodeCodecConfig.hevcConfig.chromaFormatIDC = 1;
        config.encodeCodecConfig.hevcConfig.hevcVUIParameters = vui;
    } else {
        config.encodeCodecConfig.h264Config.repeatSPSPPS = 0;
        config.encodeCodecConfig.h264Config.disableSPSPPS = 0;
        config.encodeCodecConfig.h264Config.outputAUD = 0;
        config.encodeCodecConfig.h264Config.idrPeriod = (uint32_t)gop;
        config.encodeCodecConfig.h264Config.chromaFormatIDC = 1;
        config.encodeCodecConfig.h264Config.h264VUIParameters = vui;
    }
    NV_ENC_INITIALIZE_PARAMS init;
    memset(&init, 0, sizeof(init));
    init.version = NV_ENC_INITIALIZE_PARAMS_VER;
    init.encodeGUID = *codec_guid;
    init.presetGUID = *preset;
    init.encodeWidth = (uint32_t)cfg->width;
    init.encodeHeight = (uint32_t)cfg->height;
    init.darWidth = (uint32_t)cfg->width;
    init.darHeight = (uint32_t)cfg->height;
    init.frameRateNum = (uint32_t)cfg->fps;
    init.frameRateDen = 1;
    init.enableEncodeAsync = 0;
    init.enablePTD = 1;
    init.tuningInfo = tuning;
    init.encodeConfig = &config;
    status = enc->fn.nvEncInitializeEncoder(enc->nv, &init);
    if (status != NV_ENC_SUCCESS) {
        nvenc_log_last_error(enc, err, err_len, "nvEncInitializeEncoder failed");
        return -1;
    }
    enc->nv_initialized = 1;
    uint8_t header_buffer[16384];
    uint32_t header_size = 0;
    NV_ENC_SEQUENCE_PARAM_PAYLOAD seq;
    memset(&seq, 0, sizeof(seq));
    seq.version = NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER;
    seq.inBufferSize = (uint32_t)sizeof(header_buffer);
    seq.spsppsBuffer = header_buffer;
    seq.outSPSPPSPayloadSize = &header_size;
    status = enc->fn.nvEncGetSequenceParams(enc->nv, &seq);
    if (status != NV_ENC_SUCCESS) {
        nvenc_log_last_error(enc, err, err_len, "nvEncGetSequenceParams failed");
        return -1;
    }
    if (header_size > 0) {
        enc->headers = (uint8_t *)malloc(header_size);
        if (!enc->headers) {
            set_error(err, err_len, "out of memory copying NVENC headers");
            return -1;
        }
        memcpy(enc->headers, header_buffer, header_size);
        enc->headers_size = header_size;
    }
    int pool = 8 + cfg->b_frames + (cfg->lookahead > 0 ? cfg->lookahead : 0);
    if (pool > 64) {
        pool = 64;
    }
    if (pool < 8) {
        pool = 8;
    }
    enc->in_count = pool;
    enc->out_count = pool;
    enc->in_reg = (NV_ENC_REGISTERED_PTR *)calloc((size_t)pool, sizeof(NV_ENC_REGISTERED_PTR));
    enc->in_map = (NV_ENC_INPUT_PTR *)calloc((size_t)pool, sizeof(NV_ENC_INPUT_PTR));
    enc->in_dev = (CUdeviceptr *)calloc((size_t)pool, sizeof(CUdeviceptr));
    enc->out_bufs = (NV_ENC_OUTPUT_PTR *)calloc((size_t)pool, sizeof(NV_ENC_OUTPUT_PTR));
    enc->out_free = (int *)calloc((size_t)pool, sizeof(int));
    enc->pending_slots = (int *)calloc((size_t)pool, sizeof(int));
    if (!enc->in_reg || !enc->in_map || !enc->in_dev || !enc->out_bufs || !enc->out_free ||
        !enc->pending_slots) {
        set_error(err, err_len, "out of memory allocating NVENC buffers");
        return -1;
    }
    for (int i = 0; i < pool; i++) {
        if (cuMemAlloc_v2(&enc->in_dev[i], enc->frame_size) != 0) {
            set_error(err, err_len, "cuMemAlloc failed");
            return -1;
        }
        NV_ENC_REGISTER_RESOURCE reg;
        memset(&reg, 0, sizeof(reg));
        reg.version = NV_ENC_REGISTER_RESOURCE_VER;
        reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR;
        reg.width = (uint32_t)cfg->width;
        reg.height = (uint32_t)cfg->height;
        reg.pitch = (uint32_t)cfg->width;
        reg.resourceToRegister = (void *)(uintptr_t)enc->in_dev[i];
        reg.bufferFormat = NV_ENC_BUFFER_FORMAT_NV12;
        reg.bufferUsage = NV_ENC_INPUT_IMAGE;
        status = enc->fn.nvEncRegisterResource(enc->nv, &reg);
        if (status != NV_ENC_SUCCESS) {
            nvenc_log_last_error(enc, err, err_len, "nvEncRegisterResource failed");
            return -1;
        }
        enc->in_reg[i] = reg.registeredResource;
        NV_ENC_MAP_INPUT_RESOURCE map;
        memset(&map, 0, sizeof(map));
        map.version = NV_ENC_MAP_INPUT_RESOURCE_VER;
        map.registeredResource = enc->in_reg[i];
        status = enc->fn.nvEncMapInputResource(enc->nv, &map);
        if (status != NV_ENC_SUCCESS) {
            nvenc_log_last_error(enc, err, err_len, "nvEncMapInputResource failed");
            return -1;
        }
        enc->in_map[i] = map.mappedResource;
    }
    for (int i = 0; i < pool; i++) {
        NV_ENC_CREATE_BITSTREAM_BUFFER create;
        memset(&create, 0, sizeof(create));
        create.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
        status = enc->fn.nvEncCreateBitstreamBuffer(enc->nv, &create);
        if (status != NV_ENC_SUCCESS) {
            nvenc_log_last_error(enc, err, err_len, "nvEncCreateBitstreamBuffer failed");
            return -1;
        }
        enc->out_bufs[i] = create.bitstreamBuffer;
        enc->out_free[enc->out_free_count++] = pool - 1 - i;
    }
    return 0;
}

static int nvenc_encode(CamVideoEncoder *enc, const uint8_t *frame, int64_t frame_index, char *err,
                        size_t err_len) {
    if (enc->nv_flushed) {
        set_error(err, err_len, "NVENC encoder already flushed");
        return -1;
    }
    int in_slot = (int)(enc->nvenc_submitted % enc->in_count);
    if (cuMemcpyHtoD_v2(enc->in_dev[in_slot], frame, enc->frame_size) != 0) {
        set_error(err, err_len, "cuMemcpyHtoD failed");
        return -1;
    }
    if (enc->out_free_count == 0) {
        set_error(err, err_len, "NVENC has no free output buffer");
        return -1;
    }
    int out_slot = enc->out_free[--enc->out_free_count];
    NV_ENC_PIC_PARAMS pic;
    memset(&pic, 0, sizeof(pic));
    pic.version = NV_ENC_PIC_PARAMS_VER;
    pic.inputWidth = (uint32_t)enc->width;
    pic.inputHeight = (uint32_t)enc->height;
    pic.inputPitch = (uint32_t)enc->width;
    pic.inputBuffer = enc->in_map[in_slot];
    pic.outputBitstream = enc->out_bufs[out_slot];
    pic.bufferFmt = NV_ENC_BUFFER_FORMAT_NV12;
    pic.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
    pic.inputTimeStamp = (uint64_t)frame_index;
    pic.inputDuration = 1;
    NVENCSTATUS status;
    for (;;) {
        status = enc->fn.nvEncEncodePicture(enc->nv, &pic);
        if (status == NV_ENC_ERR_ENCODER_BUSY) {
            usleep(1000);
            continue;
        }
        break;
    }
    if (status != NV_ENC_SUCCESS && status != NV_ENC_ERR_NEED_MORE_INPUT) {
        enc->out_free[enc->out_free_count++] = out_slot;
        const char *detail = enc->fn.nvEncGetLastErrorString(enc->nv);
        set_error(err, err_len, "nvEncEncodePicture failed: %s (%d): %s", nv_status_text(status),
                  (int)status, detail ? detail : "");
        return -1;
    }
    enc->pending_slots[enc->pending_tail] = out_slot;
    enc->pending_tail = (enc->pending_tail + 1) % enc->out_count;
    enc->pending_count++;
    enc->nvenc_submitted++;
    if (nv_drain_outputs(enc, 0, err, err_len) < 0) {
        return -1;
    }
    return 0;
}

static int nvenc_flush(CamVideoEncoder *enc, char *err, size_t err_len) {
    if (enc->nv_flushed) {
        return 0;
    }
    NV_ENC_PIC_PARAMS eos;
    memset(&eos, 0, sizeof(eos));
    eos.version = NV_ENC_PIC_PARAMS_VER;
    eos.encodePicFlags = NV_ENC_PIC_FLAG_EOS;
    eos.bufferFmt = NV_ENC_BUFFER_FORMAT_NV12;
    eos.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
    NVENCSTATUS status = enc->fn.nvEncEncodePicture(enc->nv, &eos);
    if (status != NV_ENC_SUCCESS && status != NV_ENC_ERR_NEED_MORE_INPUT) {
        const char *detail = enc->fn.nvEncGetLastErrorString(enc->nv);
        set_error(err, err_len, "NVENC flush failed: %s (%d): %s", nv_status_text(status),
                  (int)status, detail ? detail : "");
        return -1;
    }
    enc->nv_flushed = 1;
    return nv_drain_outputs(enc, 1, err, err_len);
}

CamVideoEncoder *cam_video_encoder_create(const CamVideoConfig *cfg, char *err, size_t err_len) {
    if (!cfg || cfg->width <= 0 || cfg->height <= 0 || cfg->fps <= 0 ||
        cfg->keyframe_seconds <= 0 || cfg->cq < -1 || cfg->cq > 51 ||
        (cfg->cq < 0 && cfg->bitrate_kbps <= 0)) {
        set_error(err, err_len, "invalid video encoder configuration");
        return NULL;
    }
    CamVideoEncoder *enc = (CamVideoEncoder *)calloc(1, sizeof(CamVideoEncoder));
    if (!enc) {
        set_error(err, err_len, "out of memory");
        return NULL;
    }
    enc->codec = cfg->codec;
    enc->width = cfg->width;
    enc->height = cfg->height;
    enc->fps = cfg->fps;
    enc->bitrate_kbps = cfg->bitrate_kbps;
    enc->gop = cfg->fps * cfg->keyframe_seconds;
    enc->b_frames = cfg->b_frames;
    enc->frame_size = (size_t)cfg->width * (size_t)cfg->height * 3 / 2;
    int result;
    if (cfg->backend == CAM_VIDEO_BACKEND_X264) {
        if (cfg->codec != CAM_VIDEO_CODEC_H264) {
            set_error(err, err_len, "x264 backend only supports H.264");
            result = -1;
        } else {
            result = x264_create(enc, cfg, err, err_len);
        }
    } else {
        result = nvenc_create(enc, cfg, err, err_len);
    }
    if (result < 0) {
        cam_video_encoder_destroy(enc);
        return NULL;
    }
    return enc;
}

void cam_video_encoder_destroy(CamVideoEncoder *enc) {
    if (!enc) {
        return;
    }
    while (enc->head) {
        PacketNode *next = enc->head->next;
        free(enc->head->packet.data);
        free(enc->head);
        enc->head = next;
    }
    enc->tail = NULL;
    free(enc->headers);
    enc->headers = NULL;
    enc->headers_size = 0;
    if (enc->x264) {
        if (enc->x264_pic_allocated) {
            x264_picture_clean(&enc->x264_pic_in);
            enc->x264_pic_allocated = 0;
        }
        x264_encoder_close(enc->x264);
        enc->x264 = NULL;
    }
    if (enc->nv) {
        nvenc_cleanup(enc);
    } else {
        free(enc->in_reg);
        free(enc->in_map);
        free(enc->in_dev);
        free(enc->out_bufs);
        free(enc->out_free);
        free(enc->pending_slots);
        if (enc->cu_context_ready) {
            cuCtxDestroy_v2(enc->cu_ctx);
        }
    }
    free(enc);
}

int cam_video_encoder_headers(CamVideoEncoder *enc, uint8_t *buf, size_t cap, size_t *out_len,
                              char *err, size_t err_len) {
    if (!enc || !out_len) {
        set_error(err, err_len, "invalid header request");
        return -1;
    }
    if (enc->headers_size > cap || (!buf && enc->headers_size > 0)) {
        set_error(err, err_len, "sequence header buffer too small");
        return -1;
    }
    if (enc->headers_size > 0) {
        memcpy(buf, enc->headers, enc->headers_size);
    }
    *out_len = enc->headers_size;
    return 0;
}

int cam_video_encoder_encode(CamVideoEncoder *enc, const uint8_t *frame, int64_t frame_index,
                             char *err, size_t err_len) {
    if (!enc || !frame) {
        set_error(err, err_len, "invalid encode request");
        return -1;
    }
    if (enc->x264) {
        return x264_encode(enc, frame, frame_index, err, err_len);
    }
    if (enc->nv) {
        return nvenc_encode(enc, frame, frame_index, err, err_len);
    }
    set_error(err, err_len, "encoder is not initialized");
    return -1;
}

int cam_video_encoder_flush(CamVideoEncoder *enc, char *err, size_t err_len) {
    if (!enc) {
        return 0;
    }
    if (enc->x264) {
        return x264_flush(enc, err, err_len);
    }
    if (enc->nv) {
        return nvenc_flush(enc, err, err_len);
    }
    return 0;
}

int cam_video_encoder_next_packet(CamVideoEncoder *enc, CamVideoPacket *out) {
    if (!enc || !out || !enc->head) {
        return 0;
    }
    PacketNode *node = enc->head;
    enc->head = node->next;
    if (!enc->head) {
        enc->tail = NULL;
    }
    *out = node->packet;
    free(node);
    return 1;
}

void cam_video_encoder_free_packet(CamVideoPacket *pkt) {
    if (!pkt) {
        return;
    }
    free(pkt->data);
    pkt->data = NULL;
    pkt->size = 0;
}
